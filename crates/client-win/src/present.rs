//! The presenter thread: decodes frames as they arrive and shows the newest at once.
//!
//! The picture goes decoder texture → D3D11 video processor (NV12 to RGB and the fit to the
//! window, in one pass) → our swap chain, which is a DirectComposition visual underneath gpui's
//! transparent layer, so the controls draw on top of it. Nothing waits for vsync: a frame is
//! presented the moment it's decoded.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use proto::Codec;
use proto::video::Frame;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::Interface;

use crate::decoder::{self, Decoder, Picture};
use crate::state::{Phase, Shared};

pub enum Job {
    /// A new stream: the next frames need a fresh decoder.
    Start { codec: Codec, size: (u32, u32) },
    Frame(Frame),
    /// No stream: show black.
    Stop,
}

/// Set when the decoder choked on a frame; the network thread asks the Mac for a keyframe.
pub static NEED_KEYFRAME: AtomicBool = AtomicBool::new(false);

pub fn spawn(shared: Arc<Shared>) -> Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("presenter".into())
        .spawn(move || {
            if let Err(e) = run(&shared, rx) {
                eprintln!("presenter: {e:#}");
                shared.update(|s| s.phase = Phase::Failed(format!("{e:#}")));
            }
        })
        .expect("spawn presenter");
    tx
}

struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
}

impl Gpu {
    /// A device on the fastest GPU (the RTX card, not the processor's graphics).
    fn new() -> Result<Gpu> {
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
        let adapter: IDXGIAdapter1 =
            unsafe { factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) }?;
        if let Ok(desc) = unsafe { adapter.GetDesc1() } {
            let name = String::from_utf16_lossy(&desc.Description);
            eprintln!("GPU: {}", name.trim_end_matches('\0'));
        }
        let (mut device, mut ctx) = (None, None);
        unsafe {
            D3D11CreateDevice(
                &adapter,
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
        // The decoder uses the device from its own threads.
        let mt: ID3D11Multithread = device.cast()?;
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        // Never queue frames ahead of the screen.
        let dxgi: IDXGIDevice1 = device.cast()?;
        unsafe { dxgi.SetMaximumFrameLatency(1) }?;
        let vdev: ID3D11VideoDevice = device.cast().context("no video device")?;
        let vctx: ID3D11VideoContext = ctx.cast().context("no video context")?;
        Ok(Gpu { device, ctx, vdev, vctx })
    }
}

/// Our swap chain under gpui's layer.
struct Swap {
    chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    w: u32,
    h: u32,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Swap {
    fn new(gpu: &Gpu, hwnd: HWND, w: u32, h: u32) -> Result<Swap> {
        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(1),
            Height: h.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        let chain = unsafe { factory.CreateSwapChainForComposition(&gpu.device, &desc, None) }
            .context("CreateSwapChainForComposition")?;
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi) }.context("DCompositionCreateDevice")?;
        // Not topmost: under gpui's own target on the same window.
        let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, false) }.context("CreateTargetForHwnd")?;
        let visual = unsafe { dcomp.CreateVisual() }?;
        unsafe {
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
        }
        let mut swap = Swap { chain, rtv: None, w: desc.Width, h: desc.Height, _dcomp: dcomp, _target: target, _visual: visual };
        swap.make_rtv(gpu)?;
        Ok(swap)
    }

    fn make_rtv(&mut self, gpu: &Gpu) -> Result<()> {
        let buffer: ID3D11Texture2D = unsafe { self.chain.GetBuffer(0) }?;
        let mut rtv = None;
        unsafe { gpu.device.CreateRenderTargetView(&buffer, None, Some(&mut rtv)) }?;
        self.rtv = rtv;
        Ok(())
    }

    /// Grows the buffers to cover w x h; never shrinks (the window clips them anyway, and a
    /// resize never shows what's behind the window). True if they changed.
    fn ensure(&mut self, gpu: &Gpu, w: u32, h: u32) -> Result<bool> {
        if w <= self.w && h <= self.h {
            return Ok(false);
        }
        let (w, h) = (w.max(self.w), h.max(self.h));
        self.rtv = None;
        unsafe {
            gpu.ctx.OMSetRenderTargets(None, None);
            gpu.ctx.ClearState();
            gpu.ctx.Flush();
            self.chain.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.w = w;
        self.h = h;
        self.make_rtv(gpu)?;
        Ok(true)
    }

    fn back_buffer(&self) -> Result<ID3D11Texture2D> {
        Ok(unsafe { self.chain.GetBuffer(0) }?)
    }

    fn present(&self) -> Result<()> {
        unsafe { self.chain.Present(0, DXGI_PRESENT(0)) }.ok().context("Present")
    }

    fn clear(&self, gpu: &Gpu) -> Result<()> {
        if let Some(rtv) = &self.rtv {
            unsafe { gpu.ctx.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0]) };
        }
        self.present()
    }
}

/// The video processor for one input surface size and one output size.
struct Processor {
    key: (u32, u32, u32, u32),
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    output: ID3D11VideoProcessorOutputView,
    /// Input views per decoder texture slice (the decoder cycles through a fixed set).
    inputs: HashMap<(usize, u32), (ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
}

impl Processor {
    fn new(gpu: &Gpu, swap: &Swap, (iw, ih): (u32, u32)) -> Result<Processor> {
        let (ow, oh) = (swap.w, swap.h);
        let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: iw,
            InputHeight: ih,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let en = unsafe { gpu.vdev.CreateVideoProcessorEnumerator(&desc) }.context("video processor enumerator")?;
        let vp = unsafe { gpu.vdev.CreateVideoProcessor(&en, 0) }.context("CreateVideoProcessor")?;
        let c = &gpu.vctx;
        unsafe {
            c.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Convert and scale, nothing else (no "enhancements" that cost time).
            c.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } },
            };
            c.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
            if let Ok(c1) = c.cast::<ID3D11VideoContext1>() {
                // The Mac encodes BT.709, limited range.
                c1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
                c1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            }
        }
        let vdesc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut output = None;
        unsafe { gpu.vdev.CreateVideoProcessorOutputView(&swap.back_buffer()?, &en, &vdesc, Some(&mut output)) }
            .context("video processor output view")?;
        Ok(Processor { key: (iw, ih, ow, oh), en, vp, output: output.context("no output view")?, inputs: HashMap::new() })
    }

    fn input(&mut self, gpu: &Gpu, tex: &ID3D11Texture2D, slice: u32) -> Result<ID3D11VideoProcessorInputView> {
        let key = (tex.as_raw() as usize, slice);
        if let Some((_, view)) = self.inputs.get(&key) {
            return Ok(view.clone());
        }
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice },
            },
        };
        let mut view = None;
        unsafe { gpu.vdev.CreateVideoProcessorInputView(tex, &self.en, &desc, Some(&mut view)) }
            .context("video processor input view")?;
        let view = view.context("no input view")?;
        if self.inputs.len() > 64 {
            self.inputs.clear();
        }
        self.inputs.insert(key, (tex.clone(), view.clone()));
        Ok(view)
    }
}

fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut r) };
    ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
}

/// The picture fitted into the window, centred, on whole pixels (1:1 when the sizes match).
fn fit((vw, vh): (u32, u32), (cw, ch): (u32, u32)) -> RECT {
    let (vw, vh, cw, ch) = (vw.max(1) as f32, vh.max(1) as f32, cw as f32, ch as f32);
    let scale = (cw / vw).min(ch / vh);
    let (w, h) = ((vw * scale).round(), (vh * scale).round());
    let (x, y) = (((cw - w) / 2.0).floor(), ((ch - h) / 2.0).floor());
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

struct Presenter<'a> {
    shared: &'a Shared,
    gpu: Gpu,
    hwnd: HWND,
    swap: Option<Swap>,
    processor: Option<Processor>,
    decoder: Option<Decoder>,
    stream: Option<(Codec, (u32, u32))>,
    last: Option<Picture>,
    drawn_for: (u32, u32),
    frame_no: i64,
}

impl Presenter<'_> {
    fn draw(&mut self, pic: &Picture) -> Result<()> {
        let size = client_size(self.hwnd);
        let swap = match &mut self.swap {
            Some(s) => s,
            None => self.swap.insert(Swap::new(&self.gpu, self.hwnd, size.0, size.1)?),
        };
        // The processor holds a view of the back buffer: let go of it before the buffers grow,
        // or the resize fails.
        if size.0 > swap.w || size.1 > swap.h {
            self.processor = None;
        }
        swap.ensure(&self.gpu, size.0, size.1)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { pic.texture.GetDesc(&mut desc) };
        let key = (desc.Width, desc.Height, swap.w, swap.h);
        if self.processor.as_ref().is_none_or(|p| p.key != key) {
            self.processor = None;
            self.processor = Some(Processor::new(&self.gpu, swap, (desc.Width, desc.Height))?);
        }
        let p = self.processor.as_mut().expect("made above");
        let (vw, vh) = (pic.visible.0.min(desc.Width), pic.visible.1.min(desc.Height));
        let source = RECT { left: 0, top: 0, right: vw as i32, bottom: vh as i32 };
        let dest = fit((vw, vh), size);
        crate::input::set_video(
            (dest.left, dest.top, dest.right, dest.bottom),
            (dest.right - dest.left) as f32 / vw.max(1) as f32,
        );
        let whole = RECT { left: 0, top: 0, right: swap.w as i32, bottom: swap.h as i32 };
        let input = p.input(&self.gpu, &pic.texture, pic.slice)?;
        let c = &self.gpu.vctx;
        unsafe {
            c.VideoProcessorSetStreamSourceRect(&p.vp, 0, true, Some(&source));
            c.VideoProcessorSetStreamDestRect(&p.vp, 0, true, Some(&dest));
            c.VideoProcessorSetOutputTargetRect(&p.vp, true, Some(&whole));
        }
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input)),
            ..Default::default()
        };
        let r = unsafe { c.VideoProcessorBlt(&p.vp, &p.output, 0, std::slice::from_ref(&stream)) };
        drop(std::mem::ManuallyDrop::into_inner(stream.pInputSurface));
        r.context("VideoProcessorBlt")?;
        swap.present()?;
        self.drawn_for = size;
        Ok(())
    }

    fn black(&mut self) -> Result<()> {
        self.last = None;
        if let Some(s) = &self.swap {
            s.clear(&self.gpu)?;
        }
        Ok(())
    }

    /// Black over the whole window while there's no picture: the swap chain is the window's
    /// only backdrop, so without it the window is see-through.
    fn cover(&mut self) -> Result<()> {
        let size = client_size(self.hwnd);
        if self.swap.as_ref().is_some_and(|s| s.w >= size.0 && s.h >= size.1) {
            return Ok(());
        }
        self.processor = None; // it holds a view of the back buffer
        match &mut self.swap {
            Some(s) => {
                s.ensure(&self.gpu, size.0, size.1)?;
            }
            None => self.swap = Some(Swap::new(&self.gpu, self.hwnd, size.0, size.1)?),
        }
        self.swap.as_ref().expect("made above").clear(&self.gpu)
    }

    /// Decodes a frame; returns its picture if one came out.
    fn decode(&mut self, f: &Frame) -> Result<Option<Picture>> {
        if self.decoder.as_ref().is_none_or(|d| d.codec != f.codec) {
            let size = self.stream.map(|s| s.1).unwrap_or((1920, 1080));
            self.decoder = Some(Decoder::new(&self.gpu.device, f.codec, size)?);
        }
        let t = Instant::now();
        self.frame_no += 1;
        let pic = self.decoder.as_mut().expect("made above").decode(&f.data, self.frame_no * 10_000);
        self.shared.counters.decode_us.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
        match pic {
            Ok(p) => Ok(p),
            Err(e) => {
                // A frame the decoder can't take (corrupt, or a stream change it missed): start
                // over with a fresh decoder at the next keyframe.
                eprintln!("decode: {e:#}");
                self.decoder = None;
                NEED_KEYFRAME.store(true, Ordering::Relaxed);
                Ok(None)
            }
        }
    }
}

fn run(shared: &Shared, rx: Receiver<Job>) -> Result<()> {
    // The window comes first (the swap chain hangs on it).
    let hwnd = loop {
        if let Some(h) = shared.hwnd.get() {
            break HWND(*h as _);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    crate::winutil::raise_thread_priority("Games");
    decoder::startup()?;
    let mut p = Presenter {
        shared,
        gpu: Gpu::new()?,
        hwnd,
        swap: None,
        processor: None,
        decoder: None,
        stream: None,
        last: None,
        drawn_for: (0, 0),
        frame_no: 0,
    };
    loop {
        let first = match rx.recv_timeout(Duration::from_millis(16)) {
            Ok(j) => Some(j),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        // Everything waiting, in order; only the newest picture is shown.
        let mut newest: Option<(Picture, u64)> = None;
        let mut job = first;
        while let Some(j) = job {
            match j {
                Job::Start { codec, size } => {
                    p.decoder = None;
                    p.stream = Some((codec, size));
                    newest = None;
                }
                Job::Stop => {
                    p.decoder = None;
                    p.stream = None;
                    newest = None;
                    p.black()?;
                }
                Job::Frame(f) => {
                    if let Some(pic) = p.decode(&f)? {
                        newest = Some((pic, f.capture_us));
                    }
                }
            }
            job = match rx.try_recv() {
                Ok(j) => Some(j),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return Ok(()),
            };
        }
        if let Some((pic, capture_us)) = newest {
            if let Err(e) = p.draw(&pic) {
                // Start the picture over (new swap chain) rather than stop showing it.
                eprintln!("present: {e:#}");
                p.processor = None;
                p.swap = None;
                continue;
            }
            let c = &shared.counters;
            c.presented.fetch_add(1, Ordering::Relaxed);
            if let Some(l) = shared.latency_us(capture_us).filter(|l| *l < 5_000_000) {
                c.latency_us.fetch_add(l, Ordering::Relaxed);
                c.latency_max_us.fetch_max(l, Ordering::Relaxed);
                c.latency_n.fetch_add(1, Ordering::Relaxed);
            }
            p.last = Some(pic);
        } else if p.last.is_none() {
            if let Err(e) = p.cover() {
                eprintln!("present: {e:#}");
                p.swap = None;
            }
        } else if let Some(pic) = p.last.take() {
            // The window changed size: draw the last picture again to fit.
            if client_size(hwnd) != p.drawn_for
                && let Err(e) = p.draw(&pic)
            {
                eprintln!("present: {e:#}");
                p.processor = None;
                p.swap = None;
            }
            p.last = Some(pic);
        }
    }
}
