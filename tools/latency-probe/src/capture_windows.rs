//! Screen capture on Windows: DXGI Desktop Duplication. Each new desktop image comes with
//! the time DWM presented it (`LastPresentTime`), which is the "glass" time `watch` uses.

use anyhow::{Context as _, anyhow, bail};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::core::Interface;

use crate::clock;
use crate::code::{Image, Region};

pub struct Capture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    dup: IDXGIOutputDuplication,
    pub width: usize,
    pub height: usize,
    pub name: String,
    staging: Option<(ID3D11Texture2D, usize, usize)>,
    qpc_hz: f64,
    /// Desktop images DWM presented that we never saw (we were busy).
    pub missed: u64,
}

/// A new desktop image (or the part of it asked for).
pub struct Grab {
    /// When DWM presented it, on `clock::now_ms`'s clock.
    pub t_ms: f64,
}

fn outputs() -> anyhow::Result<Vec<(IDXGIAdapter1, IDXGIOutput)>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut all = Vec::new();
    let mut a = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
        let mut o = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(o) } {
            all.push((adapter.clone(), output));
            o += 1;
        }
        a += 1;
    }
    Ok(all)
}

impl Capture {
    /// Duplicates monitor `index` (in DXGI's order; 0 is usually the main one).
    pub fn new(index: usize) -> anyhow::Result<Self> {
        unsafe {
            // Physical pixels, whatever the scaling.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let all = outputs()?;
        let count = all.len();
        let (adapter, output) = all
            .into_iter()
            .nth(index)
            .ok_or_else(|| anyhow!("no monitor {index}; this PC has {count}"))?;
        let desc = unsafe { output.GetDesc()? };
        let r = desc.DesktopCoordinates;
        let name = String::from_utf16_lossy(&desc.DeviceName)
            .trim_end_matches('\0')
            .to_string();
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                &adapter.cast::<IDXGIAdapter>()?,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("creating a Direct3D 11 device")?;
        }
        let (device, context) = (device.unwrap(), context.unwrap());
        let output: IDXGIOutput1 = output.cast()?;
        let dup =
            unsafe { output.DuplicateOutput(&device) }.context("starting Desktop Duplication")?;
        let mut hz = 0i64;
        unsafe { QueryPerformanceFrequency(&mut hz)? };
        Ok(Capture {
            device,
            context,
            output,
            dup,
            width: (r.right - r.left) as usize,
            height: (r.bottom - r.top) as usize,
            name,
            staging: None,
            qpc_hz: hz as f64,
            missed: 0,
        })
    }

    /// QPC ticks to `clock::now_ms` time.
    fn qpc_to_ms(&self, ticks: i64) -> f64 {
        let mut now = 0i64;
        let local = clock::now_ms();
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        local - (now - ticks) as f64 * 1000.0 / self.qpc_hz
    }

    /// Waits up to `timeout_ms` for a new desktop image, copies `region` of it (or all of it)
    /// and hands it to `f`. `None` when nothing new was presented.
    pub fn next<R>(
        &mut self,
        timeout_ms: u32,
        region: Option<Region>,
        f: impl FnOnce(&Image, Grab) -> R,
    ) -> anyhow::Result<Option<R>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match unsafe {
            self.dup
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
        } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                // Mode change, UAC prompt, fullscreen app switching: start again.
                self.dup = unsafe { self.output.DuplicateOutput(&self.device) }
                    .context("restarting Desktop Duplication")?;
                return Ok(None);
            }
            Err(e) => return Err(e).context("AcquireNextFrame"),
        }
        let result = self.copy(&info, resource, region);
        unsafe {
            let _ = self.dup.ReleaseFrame();
        }
        let Some(t_ms) = result? else { return Ok(None) };
        let (tex, w, h) = self.staging.clone().unwrap();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(&tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?
        };
        let pitch = mapped.RowPitch as usize;
        let data = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, pitch * h) };
        let image = Image {
            data,
            width: w,
            height: h,
            stride: pitch,
            bpp: 4,
        };
        let r = f(&image, Grab { t_ms });
        unsafe { self.context.Unmap(&tex, 0) };
        Ok(Some(r))
    }

    fn copy(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<IDXGIResource>,
        region: Option<Region>,
    ) -> anyhow::Result<Option<f64>> {
        // Only the pointer moved.
        if info.LastPresentTime == 0 {
            return Ok(None);
        }
        if info.AccumulatedFrames > 1 {
            self.missed += info.AccumulatedFrames as u64 - 1;
        }
        let t_ms = self.qpc_to_ms(info.LastPresentTime);
        let src: ID3D11Texture2D = resource
            .ok_or_else(|| anyhow!("no desktop image"))?
            .cast()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            bail!(
                "the desktop is in format {:?}, not 8-bit BGRA (HDR on?)",
                desc.Format
            );
        }
        let full = Region {
            x: 0,
            y: 0,
            w: desc.Width as usize,
            h: desc.Height as usize,
        };
        let r = region.unwrap_or(full);
        let (w, h) = (
            r.w.min(full.w - r.x.min(full.w)),
            r.h.min(full.h - r.y.min(full.h)),
        );
        if w == 0 || h == 0 {
            bail!("capture region is off the screen");
        }
        if !matches!(self.staging, Some((_, sw, sh)) if sw == w && sh == h) {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: desc.SampleDesc,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut tex = None;
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut tex))?
            };
            self.staging = Some((tex.unwrap(), w, h));
        }
        let (dst, _, _) = self.staging.as_ref().unwrap();
        let b = D3D11_BOX {
            left: r.x as u32,
            top: r.y as u32,
            front: 0,
            right: (r.x + w) as u32,
            bottom: (r.y + h) as u32,
            back: 1,
        };
        unsafe {
            self.context
                .CopySubresourceRegion(dst, 0, 0, 0, 0, &src, 0, Some(&b))
        };
        Ok(Some(t_ms))
    }
}
