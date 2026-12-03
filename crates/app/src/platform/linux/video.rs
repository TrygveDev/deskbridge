//! The picture on Linux: OpenH264 decodes on a thread of its own, the newest picture is turned
//! into BGRA there, and the window paints it as an image (gpui's sprite atlas), fitted and
//! centred over black.
//!
//! Every picture is a new image to gpui, so a texture of its own in the atlas; the paint side
//! gives each back (`drop_image`) once the GPU is surely done with it, two frames later, so
//! nothing piles up. Pictures the window never got to paint are simply dropped.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Bounds, Corners, CursorStyle, HitboxBehavior, IntoElement, Pixels, RenderImage, Styled, canvas, point,
    px, size,
};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use super::yuv::{self, Planes};
use crate::viewer::state::{Job, NEED_KEYFRAME, Shared};

/// A picture ready to paint.
#[derive(Clone)]
struct Picture {
    image: Arc<RenderImage>,
    /// The stream's size (the image may be half that).
    size: (u32, u32),
    capture_us: u64,
}

/// The newest picture, for the next paint.
static LATEST: Mutex<Option<Picture>> = Mutex::new(None);
/// The picture's size on screen (device pixels, width << 32 | height), from the last paint:
/// the decoder halves the picture when that's all the window shows.
static ON_SCREEN: AtomicU64 = AtomicU64::new(0);
/// Set by `set_remote_cursor`: the other computer draws its pointer into the picture.
pub(super) static POINTER_IN_VIDEO: AtomicBool = AtomicBool::new(false);

pub fn spawn(shared: Arc<Shared>) -> Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("decoder".into())
        .spawn(move || run(&shared, rx))
        .expect("spawn decoder");
    tx
}

struct State {
    decoder: Option<Decoder>,
    /// After a decode error (or at the start): frames are no use until a keyframe.
    want_key: bool,
    asked_key: Option<Instant>,
    threads: usize,
}

fn run(shared: &Shared, rx: Receiver<Job>) {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4);
    let mut st = State { decoder: None, want_key: true, asked_key: None, threads };
    let mut batch = Vec::new();
    while let Ok(first) = rx.recv() {
        // Everything waiting: all of it decodes (later frames refer to earlier ones), only the
        // last picture is converted and shown.
        batch.push(first);
        loop {
            match rx.try_recv() {
                Ok(j) => batch.push(j),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let last_frame = batch.iter().rposition(|j| matches!(j, Job::Frame(_)));
        for (i, job) in batch.drain(..).enumerate() {
            match job {
                Job::Start { .. } => {
                    st.decoder = None;
                    st.want_key = true;
                    st.asked_key = None;
                }
                Job::Stop => {
                    st.decoder = None;
                    st.want_key = true;
                    *LATEST.lock().unwrap() = None;
                    shared.wake();
                }
                Job::Frame(f) => decode(shared, &mut st, &f, Some(i) == last_frame),
            }
        }
    }
}

fn decode(shared: &Shared, st: &mut State, f: &proto::video::Frame, show: bool) {
    if st.want_key && !f.keyframe {
        // Ask again now and then in case the keyframe got lost too.
        if st.asked_key.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            st.asked_key = Some(Instant::now());
            NEED_KEYFRAME.store(true, Ordering::Relaxed);
        }
        return;
    }
    if st.decoder.is_none() {
        match Decoder::new() {
            Ok(d) => st.decoder = Some(d),
            Err(e) => {
                eprintln!("decoder: {e}");
                return;
            }
        }
    }
    let t = Instant::now();
    let decoder = st.decoder.as_mut().expect("made above");
    let picture = match decoder.decode(&f.data) {
        Ok(Some(yuv)) if show => {
            let (w, h) = yuv.dimensions();
            let (ys, us, vs) = yuv.strides();
            debug_assert_eq!(us, vs);
            let planes = Planes { y: yuv.y(), u: yuv.u(), v: yuv.v(), y_stride: ys, uv_stride: us, width: w, height: h };
            Some(convert(&planes, st.threads))
        }
        Ok(_) => None,
        Err(e) => {
            // A frame the decoder can't take (corrupt, or references it never saw): start
            // over at the next keyframe.
            eprintln!("decode: {e}");
            st.decoder = None;
            st.want_key = true;
            st.asked_key = Some(Instant::now());
            NEED_KEYFRAME.store(true, Ordering::Relaxed);
            None
        }
    };
    st.want_key = st.decoder.is_none();
    shared.counters.decode_us.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
    if let Some((image, size)) = picture {
        *LATEST.lock().unwrap() = Some(Picture { image, size, capture_us: f.capture_us });
        shared.wake();
    }
}

/// The planes as a gpui image (halved when the window shows no more than that).
fn convert(p: &Planes, threads: usize) -> (Arc<RenderImage>, (u32, u32)) {
    let screen = ON_SCREEN.load(Ordering::Relaxed);
    let (sw, sh) = ((screen >> 32) as usize, (screen & 0xffff_ffff) as usize);
    let half = sw > 0 && sh > 0 && sw * 2 <= p.width + 2 && sh * 2 <= p.height + 2 && p.width >= 2 && p.height >= 2;
    let (w, h) = yuv::out_size(p.width, p.height, half);
    // A fresh buffer each time: the image keeps it.
    let mut out = vec![0u8; w * h * 4];
    yuv::to_bgra(p, half, &mut out, threads);
    let img = image::RgbaImage::from_raw(w as u32, h as u32, out).expect("sized above");
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(img)]));
    (image, (p.width as u32, p.height as u32))
}

/// The picture fitted into `area`, centred, on whole device pixels.
fn fit(area: Bounds<Pixels>, (vw, vh): (u32, u32), scale: f32) -> Bounds<Pixels> {
    let (cw, ch) = (f32::from(area.size.width) * scale, f32::from(area.size.height) * scale);
    let s = (cw / vw.max(1) as f32).min(ch / vh.max(1) as f32);
    let (w, h) = ((vw as f32 * s).round(), (vh as f32 * s).round());
    let (x, y) = (((cw - w) / 2.0).floor(), ((ch - h) / 2.0).floor());
    Bounds {
        origin: point(area.origin.x + px(x / scale), area.origin.y + px(y / scale)),
        size: size(px(w / scale), px(h / scale)),
    }
}

/// Images painted lately, with the paint they were last in: the GPU may still be reading the
/// last two frames' textures.
struct Painted {
    paint: u64,
    images: VecDeque<(u64, Arc<RenderImage>)>,
    /// The last picture counted as shown.
    counted: Option<gpui::ImageId>,
}

thread_local! {
    static PAINTED: RefCell<Painted> = const { RefCell::new(Painted { paint: 0, images: VecDeque::new(), counted: None }) };
}

pub fn element(shared: &Arc<Shared>) -> AnyElement {
    let shared = shared.clone();
    canvas(
        |bounds, window, _| {
            let picture = LATEST.lock().unwrap().clone();
            let place = picture.as_ref().map(|p| fit(bounds, p.size, window.scale_factor()));
            let hitbox = place.map(|b| window.insert_hitbox(b, HitboxBehavior::Normal));
            (picture, place, hitbox)
        },
        move |bounds, (picture, place, hitbox), window, _| {
            window.paint_quad(gpui::fill(bounds, gpui::black()));
            let scale = window.scale_factor();
            PAINTED.with_borrow_mut(|painted| {
                painted.paint += 1;
                let now = painted.paint;
                if let (Some(p), Some(place)) = (&picture, place) {
                    let w = (f32::from(place.size.width) * scale).round() as u64;
                    let h = (f32::from(place.size.height) * scale).round() as u64;
                    ON_SCREEN.store(w << 32 | h, Ordering::Relaxed);
                    if let Err(e) = window.paint_image(place, Corners::default(), p.image.clone(), 0, false) {
                        eprintln!("paint: {e:#}");
                    }
                    match painted.images.back_mut() {
                        Some((at, img)) if img.id == p.image.id => *at = now,
                        _ => painted.images.push_back((now, p.image.clone())),
                    }
                    if painted.counted != Some(p.image.id) {
                        painted.counted = Some(p.image.id);
                        let c = &shared.counters;
                        c.presented.fetch_add(1, Ordering::Relaxed);
                        if let Some(l) = shared.latency_us(p.capture_us).filter(|l| *l < 5_000_000) {
                            c.latency_us.fetch_add(l, Ordering::Relaxed);
                            c.latency_max_us.fetch_max(l, Ordering::Relaxed);
                            c.latency_n.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                while painted.images.front().is_some_and(|(at, _)| at + 2 <= now) {
                    let (_, img) = painted.images.pop_front().expect("checked");
                    let _ = window.drop_image(img);
                }
            });
            // The other computer draws its pointer into the picture: hide ours over it while
            // the mouse goes over there (not over the controls).
            if let (Some(hitbox), Some(_)) = (hitbox, place)
                && POINTER_IN_VIDEO.load(Ordering::Relaxed)
                && super::forwarding()
                && !super::over_controls(window.mouse_position(), scale)
            {
                window.set_cursor_style(CursorStyle::None, &hitbox);
            }
        },
    )
    .size_full()
    .into_any_element()
}
