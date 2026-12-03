//! The primary monitor's picture, by DXGI Desktop Duplication, converted and scaled to the
//! stream's NV12 on the GPU (D3D11 video processor), for the encoder; and the pointer's shape.
//!
//! Duplication hands out a frame only when the screen changed. When it's still, nothing is
//! sent (the viewer keeps showing the last picture), and a keyframe request re-encodes the
//! last one. Desktop switches (a UAC prompt, the lock screen, Ctrl+Alt+Del), a resolution
//! change or a full-screen app taking over end the duplication (`DXGI_ERROR_ACCESS_LOST`): it's
//! made again, as soon as Windows allows (the secure desktop never does).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::host::HostSession;
use windows::Win32::Foundation::{HMODULE, LUID, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows::core::{Interface, PCWSTR};

use super::cursor::{self, Raw};
use super::encoder::{Encoder, Frame, Surface};
use super::input::{Injector, Rect};

/// The monitor being shared.
#[derive(Clone, Copy, Debug)]
pub struct Display {
    /// Where it is on the virtual desktop, and its size (as the desktop is oriented).
    pub rect: Rect,
    pub refresh: u32,
}

fn rect_of(r: RECT) -> Rect {
    Rect { left: r.left, top: r.top, width: r.right - r.left, height: r.bottom - r.top }
}

/// The primary monitor (the one at the desktop's origin): its GPU, its output and itself.
pub fn primary() -> Result<(IDXGIAdapter1, IDXGIOutput1, Display)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.context("CreateDXGIFactory1")?;
    let mut first = None;
    for a in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(a) }) else { break };
        for o in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else { break };
            let Ok(desc) = (unsafe { output.GetDesc() }) else { continue };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let primary = desc.DesktopCoordinates.left == 0 && desc.DesktopCoordinates.top == 0;
            let Ok(output1) = output.cast::<IDXGIOutput1>() else { continue };
            let display = Display { rect: rect_of(desc.DesktopCoordinates), refresh: refresh_rate(&desc.DeviceName) };
            if primary {
                return Ok((adapter, output1, display));
            }
            first.get_or_insert((adapter.clone(), output1, display));
        }
    }
    first.context("no monitor to share")
}

/// The monitor's refresh rate (Hz), 60 if Windows won't say.
fn refresh_rate(device: &[u16; 32]) -> u32 {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
    if ok && (24..=1000).contains(&mode.dmDisplayFrequency) { mode.dmDisplayFrequency } else { 60 }
}

/// A D3D11 device on the GPU the monitor hangs off (duplication only works there).
pub struct Gpu {
    pub device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    pub luid: LUID,
}

impl Gpu {
    pub fn new(adapter: &IDXGIAdapter1) -> Result<Gpu> {
        let desc = unsafe { adapter.GetDesc1() }.context("adapter")?;
        let name = String::from_utf16_lossy(&desc.Description);
        eprintln!("capturing on {}", name.trim_end_matches('\0'));
        let (mut device, mut ctx) = (None, None);
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        }
        .context("D3D11CreateDevice")?;
        let device: ID3D11Device = device.context("no device")?;
        let ctx = ctx.context("no context")?;
        // The encoder uses the device from its own threads too.
        let mt: ID3D11Multithread = device.cast()?;
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        let vdev: ID3D11VideoDevice = device.cast().context("no video device")?;
        let vctx: ID3D11VideoContext = ctx.cast().context("no video context")?;
        Ok(Gpu { device, ctx, vdev, vctx, luid: desc.AdapterLuid })
    }
}

/// What the capture shares with the rest of the host.
pub struct Config {
    pub session: HostSession,
    pub encoder: Arc<Encoder>,
    pub input: Arc<Injector>,
    /// The stream's size and rate.
    pub size: (u32, u32),
    pub fps: u32,
    /// The pointer's last shape, kept across streams (DXGI says it only when it changes).
    pub pointer: Arc<Mutex<Option<Raw>>>,
}

/// The duplicated desktop image, copied out of DXGI's hands, and the converter from it.
struct Converter {
    desktop: ID3D11Texture2D,
    input: ID3D11VideoProcessorInputView,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    /// NV12 textures for the encoder; one nobody else holds is free to write.
    pool: Vec<Arc<Surface>>,
    key: (u32, u32, i32),
}

struct Capturer {
    gpu: Gpu,
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    rotation: DXGI_MODE_ROTATION,
    conv: Option<Converter>,
    cfg: Config,
    /// Stream pixels per desktop pixel, for the pointer's size.
    cursor_scale: f32,
    pointer_visible: bool,
    shape_buf: Vec<u8>,
}

// D3D11 and DXGI interfaces are free-threaded; the capture thread owns these from start on.
unsafe impl Send for Capturer {}

pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Starts duplicating `output` and feeding `cfg.encoder`.
    pub fn start(gpu: Gpu, output: IDXGIOutput1, cfg: Config) -> Result<Capture> {
        let mut c = Capturer {
            gpu,
            output,
            dup: None,
            rotation: DXGI_MODE_ROTATION_IDENTITY,
            conv: None,
            cfg,
            cursor_scale: 1.0,
            pointer_visible: true,
            shape_buf: Vec::new(),
        };
        // Once here, so a capture that can't start says why at once.
        c.duplicate()?;
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("host-capture".into())
            .spawn(move || {
                crate::platform::winutil::raise_thread_priority("Capture");
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
                }
                c.run(&s);
            })
            .expect("spawn capture");
        Ok(Capture { stop, thread: Some(thread) })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// How far the duplication's image is turned from the desktop, as the video processor turns
/// it back.
fn rotation(r: DXGI_MODE_ROTATION) -> Option<D3D11_VIDEO_PROCESSOR_ROTATION> {
    match r {
        DXGI_MODE_ROTATION_ROTATE90 => Some(D3D11_VIDEO_PROCESSOR_ROTATION_270),
        DXGI_MODE_ROTATION_ROTATE180 => Some(D3D11_VIDEO_PROCESSOR_ROTATION_180),
        DXGI_MODE_ROTATION_ROTATE270 => Some(D3D11_VIDEO_PROCESSOR_ROTATION_90),
        _ => None,
    }
}

/// Microseconds since a QPC reading.
fn qpc_age_us(qpc: i64) -> u64 {
    let (now, freq) = super::qpc();
    ((now - qpc).max(0) as u128 * 1_000_000 / freq.max(1) as u128) as u64
}

impl Capturer {
    /// (Re)starts duplicating the monitor; tells the input and the pointer where it is now.
    fn duplicate(&mut self) -> Result<()> {
        self.dup = None;
        let dup = unsafe { self.output.DuplicateOutput(&self.gpu.device) }.context("DuplicateOutput")?;
        let desc = unsafe { dup.GetDesc() };
        self.rotation = desc.Rotation;
        let od = unsafe { self.output.GetDesc() }.context("output")?;
        let rect = rect_of(od.DesktopCoordinates);
        self.cfg.input.set_monitor(rect);
        self.cursor_scale = self.cfg.size.0 as f32 / rect.width.max(1) as f32;
        self.dup = Some(dup);
        // The pointer at this scale (the last shape: DXGI says only when it changes).
        let raw = self.cfg.pointer.lock().unwrap().clone();
        self.send_pointer(raw.as_ref());
        Ok(())
    }

    fn run(&mut self, stop: &AtomicBool) {
        let interval = Duration::from_secs_f64(1.0 / self.cfg.fps.max(1) as f64);
        let slack = Duration::from_millis(1);
        let mut next_due = Instant::now();
        // A new picture copied, not yet converted, and when it was shown on this screen.
        let mut dirty: Option<u64> = None;
        let mut fresh = true;
        let mut failing = false;
        while !stop.load(Ordering::Relaxed) {
            if self.dup.is_none() {
                match self.duplicate() {
                    Ok(()) => {
                        if failing {
                            eprintln!("capture: back");
                        }
                        failing = false;
                        fresh = true;
                    }
                    Err(e) => {
                        if !failing {
                            eprintln!("capture: {e:#} (the secure desktop, or a mode change); trying again");
                        }
                        failing = true;
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                }
            }
            // Polled, not waited for: AcquireNextFrame holds the device's lock while it waits,
            // and the encoder, on the same device, then can't finish a frame until the screen
            // changes again (frames came out 100-200 ms late).
            match self.acquire(0, fresh) {
                Ok(Some(us)) => {
                    dirty = Some(us);
                    fresh = false;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => {
                    if e.code() != DXGI_ERROR_ACCESS_LOST {
                        eprintln!("capture: {e}");
                    }
                    self.dup = None;
                    continue;
                }
            }
            let now = Instant::now();
            if let Some(us) = dirty
                && now + slack >= next_due
            {
                match self.convert(us) {
                    Ok(Some(frame)) => self.cfg.encoder.push(frame),
                    Ok(None) => {}
                    Err(e) => eprintln!("capture: convert: {e:#}"),
                }
                dirty = None;
                next_due = (next_due + interval).max(now);
            }
        }
    }

    /// Waits up to `ms` for the screen to change. Some(capture time) when a new picture was
    /// copied; the pointer's shape is taken care of meanwhile.
    fn acquire(&mut self, ms: u32, fresh: bool) -> windows::core::Result<Option<u64>> {
        let dup = self.dup.clone().expect("duplicating");
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        match unsafe { dup.AcquireNextFrame(ms, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) => return Err(e),
        }
        let result = (|| {
            if info.LastMouseUpdateTime != 0 {
                self.pointer(&dup, &info);
            }
            // The first frame of a duplication is the whole desktop, even with no present.
            if info.LastPresentTime == 0 && !fresh {
                return Ok(None);
            }
            let Some(resource) = resource else { return Ok(None) };
            let texture: ID3D11Texture2D = resource.cast()?;
            if let Err(e) = self.copy(&texture) {
                eprintln!("capture: {e:#}");
                return Ok(None);
            }
            let now = super::super::now_us();
            Ok(Some(if info.LastPresentTime != 0 { now.saturating_sub(qpc_age_us(info.LastPresentTime)) } else { now }))
        })();
        let _ = unsafe { dup.ReleaseFrame() };
        result
    }

    /// Copies the desktop image out (DXGI wants it back quickly), making the converter for it
    /// if its size changed.
    fn copy(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let key = (desc.Width, desc.Height, self.rotation.0);
        if self.conv.as_ref().is_none_or(|c| c.key != key) {
            self.conv = None;
            self.conv = Some(self.converter(&desc, key)?);
        }
        let conv = self.conv.as_ref().expect("made above");
        unsafe { self.gpu.ctx.CopyResource(&conv.desktop, texture) };
        Ok(())
    }

    fn converter(&self, src: &D3D11_TEXTURE2D_DESC, key: (u32, u32, i32)) -> Result<Converter> {
        let (ow, oh) = self.cfg.size;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: src.Width,
            Height: src.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: src.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut desktop = None;
        unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut desktop)) }.context("desktop texture")?;
        let desktop = desktop.context("no desktop texture")?;

        let rate = DXGI_RATIONAL { Numerator: self.cfg.fps, Denominator: 1 };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: src.Width,
            InputHeight: src.Height,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let en = unsafe { self.gpu.vdev.CreateVideoProcessorEnumerator(&content) }.context("video processor enumerator")?;
        let vp = unsafe { self.gpu.vdev.CreateVideoProcessor(&en, 0) }.context("CreateVideoProcessor")?;
        let c = &self.gpu.vctx;
        unsafe {
            c.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            c.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            if let Some(r) = rotation(self.rotation) {
                c.VideoProcessorSetStreamRotation(&vp, 0, true, r);
            }
            let whole = RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 };
            c.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&whole));
            c.VideoProcessorSetOutputTargetRect(&vp, true, Some(&whole));
            if let Ok(c1) = c.cast::<ID3D11VideoContext1>() {
                // Full-range sRGB in; BT.709 limited range out, as the viewers decode it.
                c1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                c1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            } else {
                // YCbCr BT.709 (bit 2), nominal range 16-235 (bits 4-5 = 1).
                let space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0b01_0100 };
                c.VideoProcessorSetOutputColorSpace(&vp, &space);
            }
        }
        let idesc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let mut input = None;
        unsafe { self.gpu.vdev.CreateVideoProcessorInputView(&desktop, &en, &idesc, Some(&mut input)) }
            .context("video processor input view")?;
        let rotated = if matches!(self.rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270) {
            (src.Height, src.Width)
        } else {
            (src.Width, src.Height)
        };
        eprintln!("capture: desktop {}×{} → {ow}×{oh} NV12", rotated.0, rotated.1);
        Ok(Converter { desktop, input: input.context("no input view")?, en, vp, pool: Vec::new(), key })
    }

    /// An NV12 texture nobody holds, made if need be (a few, as the encoder holds some).
    fn surface(&mut self) -> Result<Option<Arc<Surface>>> {
        let (w, h) = self.cfg.size;
        let conv = self.conv.as_mut().context("no converter")?;
        if let Some(s) = conv.pool.iter().find(|s| Arc::strong_count(s) == 1) {
            return Ok(Some(s.clone()));
        }
        if conv.pool.len() >= 6 {
            return Ok(None); // all busy: skip this picture
        }
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        if unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.is_err() {
            desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
            unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.context("NV12 texture")?;
        }
        let texture = texture.context("no NV12 texture")?;
        let vdesc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut view = None;
        unsafe { self.gpu.vdev.CreateVideoProcessorOutputView(&texture, &conv.en, &vdesc, Some(&mut view)) }
            .context("video processor output view")?;
        let s = Arc::new(Surface { texture, view: view.context("no output view")? });
        conv.pool.push(s.clone());
        Ok(Some(s))
    }

    /// The copied desktop image as an NV12 frame at the stream's size.
    fn convert(&mut self, capture_us: u64) -> Result<Option<Frame>> {
        let Some(surface) = self.surface()? else { return Ok(None) };
        let conv = self.conv.as_ref().context("no converter")?;
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(conv.input.clone())),
            ..Default::default()
        };
        let r = unsafe { self.gpu.vctx.VideoProcessorBlt(&conv.vp, &surface.view, 0, std::slice::from_ref(&stream)) };
        drop(std::mem::ManuallyDrop::into_inner(stream.pInputSurface));
        r.context("VideoProcessorBlt")?;
        // Submit the copy and conversion now: the encoder waits on them, and unflushed they'd
        // sit in the queue until the next frame's work pushed them out.
        unsafe { self.gpu.ctx.Flush() };
        Ok(Some(Frame { surface, capture_us }))
    }

    /// The pointer moved, changed shape or hid: tell the viewer what it looks like now.
    fn pointer(&mut self, dup: &IDXGIOutputDuplication, info: &DXGI_OUTDUPL_FRAME_INFO) {
        let visible = info.PointerPosition.Visible.as_bool();
        let mut changed = visible != self.pointer_visible;
        self.pointer_visible = visible;
        if info.PointerShapeBufferSize > 0 {
            self.shape_buf.resize(info.PointerShapeBufferSize as usize, 0);
            let mut needed = 0u32;
            let mut si = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let got = unsafe {
                dup.GetFramePointerShape(
                    self.shape_buf.len() as u32,
                    self.shape_buf.as_mut_ptr().cast(),
                    &mut needed,
                    &mut si,
                )
            };
            if got.is_ok()
                && let Some(kind) = cursor::Kind::from_dxgi(si.Type)
            {
                let raw = Raw {
                    kind,
                    width: si.Width,
                    height: si.Height,
                    pitch: si.Pitch,
                    hot_x: si.HotSpot.x.max(0) as u32,
                    hot_y: si.HotSpot.y.max(0) as u32,
                    data: self.shape_buf[..(needed as usize).min(self.shape_buf.len())].to_vec(),
                };
                *self.cfg.pointer.lock().unwrap() = Some(raw);
                changed = true;
            }
        }
        if changed {
            let raw = self.cfg.pointer.lock().unwrap().clone();
            self.send_pointer(raw.as_ref());
        }
    }

    fn send_pointer(&self, raw: Option<&Raw>) {
        if !self.pointer_visible {
            // Hidden (a game, a video, typing): an empty 1×1 pointer. (0×0 would mean "it's
            // in the picture".)
            self.cfg.session.set_cursor(&[0, 0, 0, 0], 1, 1, 0, 0);
            return;
        }
        if let Some(img) = raw.and_then(cursor::convert) {
            let img = cursor::scale(&img, self.cursor_scale);
            self.cfg.session.set_cursor(&img.rgba, img.width as u16, img.height as u16, img.hot_x as u16, img.hot_y as u16);
        }
    }
}

/// Fails unless Desktop Duplication works on this PC at all (it doesn't over Remote Desktop,
/// for one).
pub fn check() -> Result<Display> {
    let (adapter, output, display) = primary()?;
    let gpu = Gpu::new(&adapter)?;
    match unsafe { output.DuplicateOutput(&gpu.device) } {
        Ok(_) => Ok(display),
        Err(e) if e.code() == DXGI_ERROR_UNSUPPORTED => bail!("this PC's screen can't be captured (Remote Desktop?)"),
        // Busy or on the secure desktop just now: fine, it's tried again when someone connects.
        Err(_) => Ok(display),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_turn_back() {
        assert_eq!(rotation(DXGI_MODE_ROTATION_IDENTITY), None);
        assert_eq!(rotation(DXGI_MODE_ROTATION_UNSPECIFIED), None);
        assert_eq!(rotation(DXGI_MODE_ROTATION_ROTATE180), Some(D3D11_VIDEO_PROCESSOR_ROTATION_180));
        assert_eq!(rotation(DXGI_MODE_ROTATION_ROTATE90), Some(D3D11_VIDEO_PROCESSOR_ROTATION_270));
    }
}
