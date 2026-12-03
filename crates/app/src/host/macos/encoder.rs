//! HEVC / H.264 encoding on the Mac's media engine (VideoToolbox), tuned for latency: real-time,
//! no frame reordering (no B-frames), low-latency rate control, keyframes only when asked.
//! Output comes out as Annex B with the parameter sets in front of every keyframe.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMTimeInvalid, kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVImageBuffer, kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_ITU_R_709_2,
    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
};
use objc2_video_toolbox::*;
use proto::Codec;
use proto::annexb;

/// Where encoded frames go: (Annex B bytes, keyframe, capture time in µs).
pub type Sink = Box<dyn Fn(&[u8], bool, u64) + Send + Sync>;

/// What the output callback needs; boxed so its address stays put for VideoToolbox.
struct Output {
    codec: Codec,
    sink: Sink,
    buf: Mutex<(Vec<u8>, Vec<u8>)>,
    /// Frames handed to VideoToolbox and not yet out of the callback (encoded and sent).
    in_flight: Mutex<u32>,
    idle: Condvar,
}

impl Output {
    fn done(&self) {
        let mut n = self.in_flight.lock().unwrap();
        *n = n.saturating_sub(1);
        self.idle.notify_all();
    }
}

/// Marks a frame done when the output callback returns, however it returns.
struct Done<'a>(&'a Output);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.done();
    }
}

pub struct Encoder {
    session: CFRetained<VTCompressionSession>,
    /// Kept alive for the output callback, which points at it.
    _output: Box<Output>,
    fps: i32,
    force_key: AtomicBool,
    frame_no: AtomicI64,
    /// The last picture, to encode again as a keyframe while the screen is still.
    last: Mutex<Option<(CFRetained<CVImageBuffer>, u64)>>,
    /// Only one encode call at a time (capture queue and keyframe requests).
    encode_lock: Mutex<()>,
}

// VideoToolbox sessions are thread-safe; calls into ours are serialised by `encode_lock`.
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> i32 {
    unsafe { VTSessionSetProperty(session, key, Some(value)) }
}

fn number(v: i32) -> CFRetained<CFNumber> {
    CFNumber::new_i32(v)
}

impl Encoder {
    pub fn new(codec: Codec, width: u32, height: u32, fps: u32, kbps: u32, sink: Sink) -> Result<Encoder, String> {
        let output = Box::new(Output {
            codec,
            sink,
            buf: Mutex::new((Vec::new(), Vec::new())),
            in_flight: Mutex::new(0),
            idle: Condvar::new(),
        });
        let codec_type = match codec {
            Codec::Hevc => kCMVideoCodecType_HEVC,
            Codec::H264 => kCMVideoCodecType_H264,
        };
        let yes = CFBoolean::new(true);
        let spec = unsafe {
            CFDictionary::<CFString, CFType>::from_slices(
                &[
                    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                ],
                &[yes.as_ref(), yes.as_ref()],
            )
        };
        let mut raw: *mut VTCompressionSession = std::ptr::null_mut();
        let status = unsafe {
            VTCompressionSession::create(
                None,
                width as i32,
                height as i32,
                codec_type,
                Some(spec.as_opaque()),
                None,
                None,
                Some(output_callback),
                &*output as *const Output as *mut c_void,
                NonNull::from(&mut raw),
            )
        };
        if status != 0 || raw.is_null() {
            return Err(format!("couldn't start the {} encoder (VideoToolbox error {status})", codec.name()));
        }
        let session = unsafe { CFRetained::from_raw(NonNull::new_unchecked(raw)) };

        unsafe {
            let s: &VTCompressionSession = &session;
            let no = CFBoolean::new(false);
            set(s, kVTCompressionPropertyKey_RealTime, yes.as_ref());
            set(s, kVTCompressionPropertyKey_AllowFrameReordering, no.as_ref());
            set(s, kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, yes.as_ref());
            set(s, kVTCompressionPropertyKey_ExpectedFrameRate, &number(fps as i32));
            // Keyframes only on request (a lost frame); a long interval as a backstop.
            set(s, kVTCompressionPropertyKey_MaxKeyFrameInterval, &number(fps as i32 * 60));
            let profile = match codec {
                Codec::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
                Codec::H264 => kVTProfileLevel_H264_High_AutoLevel,
            };
            set(s, kVTCompressionPropertyKey_ProfileLevel, profile);
            set(s, kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2);
            set(s, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2);
            set(s, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2);
            session.prepare_to_encode_frames();
        }
        let enc = Encoder {
            session,
            _output: output,
            fps: fps as i32,
            force_key: AtomicBool::new(true),
            frame_no: AtomicI64::new(0),
            last: Mutex::new(None),
            encode_lock: Mutex::new(()),
        };
        enc.set_bitrate(kbps);
        Ok(enc)
    }

    pub fn set_bitrate(&self, kbps: u32) {
        let bps = (kbps as i64 * 1000).min(i32::MAX as i64) as i32;
        set(&self.session, unsafe { kVTCompressionPropertyKey_AverageBitRate }, &number(bps));
    }

    /// The next frame (or, if none comes soon, the last one again) is a keyframe.
    pub fn request_keyframe(&self) {
        self.force_key.store(true, Ordering::Relaxed);
        let last = self.last.lock().unwrap().as_ref().map(|(b, t)| (b.clone(), *t));
        if let Some((buf, capture_us)) = last {
            // The screen may be still (no new frames come): send the last picture as a keyframe now.
            self.encode_inner(&buf, capture_us);
        }
    }

    pub fn encode(&self, image: &CVImageBuffer, capture_us: u64) {
        *self.last.lock().unwrap() = Some((unsafe { CFRetained::retain(NonNull::from(image)) }, capture_us));
        self.encode_inner(image, capture_us);
    }

    fn encode_inner(&self, image: &CVImageBuffer, capture_us: u64) {
        let _one = self.encode_lock.lock().unwrap();
        let n = self.frame_no.fetch_add(1, Ordering::Relaxed);
        let pts = unsafe { CMTime::new(n, self.fps.max(1)) };
        let force = self.force_key.swap(false, Ordering::Relaxed);
        *self._output.in_flight.lock().unwrap() += 1;
        let props = force.then(|| unsafe {
            CFDictionary::<CFString, CFType>::from_slices(
                &[kVTEncodeFrameOptionKey_ForceKeyFrame],
                &[CFBoolean::new(true).as_ref()],
            )
        });
        let status = unsafe {
            self.session.encode_frame(
                image,
                pts,
                kCMTimeInvalid,
                props.as_deref().map(|d| d.as_opaque()),
                capture_us as usize as *mut c_void,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            eprintln!("encode failed: {status}");
            self.force_key.store(true, Ordering::Relaxed);
            // No callback comes for it.
            self._output.done();
        }
    }

    /// Waits (up to `timeout`) until every frame given to the encoder has been encoded and sent.
    fn wait_idle(&self, timeout: Duration) {
        let n = self._output.in_flight.lock().unwrap();
        let _ = self._output.idle.wait_timeout_while(n, timeout, |n| *n > 0);
    }
}

/// A captured frame on its way to the encoder.
struct Frame(CFRetained<CVImageBuffer>, u64);

// Image buffers are IOSurface-backed and fine to hand between threads.
unsafe impl Send for Frame {}

struct Feed {
    /// The newest frame not yet encoded, and whether to stop.
    next: Mutex<(Option<Frame>, bool)>,
    wake: Condvar,
}

/// Feeds the encoder one frame at a time, always the newest. When frames come faster than the
/// encoder and the network take them (fast motion at 120 fps can outrun the encoder at
/// 2560×1440), the older ones are dropped rather than queued: queued, every frame shown on
/// the PC was several frames old, and dragging a window lagged behind the pointer.
pub struct Feeder {
    feed: Arc<Feed>,
    thread: Option<JoinHandle<()>>,
}

impl Feeder {
    pub fn new(encoder: Arc<Encoder>) -> Feeder {
        let feed = Arc::new(Feed { next: Mutex::new((None, false)), wake: Condvar::new() });
        let f = feed.clone();
        let thread = std::thread::Builder::new()
            .name("deskbridge-encode".into())
            .spawn(move || {
                loop {
                    let frame = {
                        let mut next = f.next.lock().unwrap();
                        loop {
                            if next.1 {
                                return;
                            }
                            if let Some(frame) = next.0.take() {
                                break frame;
                            }
                            next = f.wake.wait(next).unwrap();
                        }
                    };
                    encoder.encode(&frame.0, frame.1);
                    // Frames arriving meanwhile replace each other; the newest goes next.
                    encoder.wait_idle(Duration::from_millis(250));
                }
            })
            .expect("spawn encoder feed");
        Feeder { feed, thread: Some(thread) }
    }

    /// The handle the capture gives its frames to.
    pub fn input(&self) -> FeedInput {
        FeedInput(self.feed.clone())
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.feed.next.lock().unwrap().1 = true;
        self.feed.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub struct FeedInput(Arc<Feed>);

impl FeedInput {
    /// A new frame, captured at `capture_us`: it replaces any frame still waiting.
    pub fn push(&self, image: &CVImageBuffer, capture_us: u64) {
        let frame = Frame(unsafe { CFRetained::retain(NonNull::from(image)) }, capture_us);
        self.0.next.lock().unwrap().0 = Some(frame);
        self.0.wake.notify_one();
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            // Finish what's in flight (the callback uses `output`), then shut down.
            self.session.complete_frames(kCMTimeInvalid);
            self.session.invalidate();
        }
    }
}

/// The parameter sets (VPS/SPS/PPS or SPS/PPS) and the NAL length size, from the stream's format.
fn parameter_sets(codec: Codec, desc: &CMFormatDescription, out: &mut Vec<u8>) -> usize {
    let mut count = 0usize;
    let mut len_size = 4i32;
    let mut i = 0;
    loop {
        let mut ptr: *const u8 = std::ptr::null();
        let mut size = 0usize;
        let status = unsafe {
            match codec {
                Codec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    desc, i, &mut ptr, &mut size, &mut count, &mut len_size,
                ),
                Codec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    desc, i, &mut ptr, &mut size, &mut count, &mut len_size,
                ),
            }
        };
        if status != 0 || ptr.is_null() {
            break;
        }
        annexb::push_nal(out, unsafe { std::slice::from_raw_parts(ptr, size) });
        i += 1;
        if i >= count {
            break;
        }
    }
    len_size.clamp(1, 4) as usize
}

unsafe extern "C-unwind" fn output_callback(
    refcon: *mut c_void,
    source_refcon: *mut c_void,
    status: i32,
    _flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    if refcon.is_null() {
        return;
    }
    let out = unsafe { &*(refcon as *const Output) };
    let _done = Done(out);
    if status != 0 || sample.is_null() {
        return;
    }
    let sample = unsafe { &*sample };
    let capture_us = source_refcon as usize as u64;
    let Some(block) = (unsafe { sample.data_buffer() }) else { return };
    let len = unsafe { block.data_length() };
    let mut bufs = out.buf.lock().unwrap();
    let (avcc, annex) = &mut *bufs;
    avcc.resize(len, 0);
    if unsafe { block.copy_data_bytes(0, len, NonNull::new_unchecked(avcc.as_mut_ptr().cast())) } != 0 {
        return;
    }
    annex.clear();
    // NAL length size and, for keyframes, the parameter sets up front.
    let mut len_size = 4;
    let mut params = Vec::new();
    if let Some(desc) = unsafe { sample.format_description() } {
        len_size = parameter_sets(out.codec, &desc, &mut params);
    }
    let key = annexb::avcc_is_keyframe(out.codec, avcc, len_size);
    if key {
        annex.extend_from_slice(&params);
    }
    if annexb::avcc_to_annexb(avcc, len_size, annex) {
        (out.sink)(annex, key, capture_us);
    }
}
