//! HEVC / H.264 decoding with Windows' own decoders (Media Foundation), on the GPU: given our
//! D3D11 device they decode with DXVA straight into D3D11 textures, which the presenter blits
//! to the screen without the picture ever touching the CPU. Low-latency mode makes them hand
//! out each picture as soon as it's decoded instead of holding a few back for reordering.

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, bail};
use proto::Codec;
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, Interface};

pub struct Decoder {
    mft: IMFTransform,
    _manager: IMFDXGIDeviceManager,
    pub codec: Codec,
    /// The visible picture (the decoder's surfaces can be a little bigger, aligned).
    pub visible: (u32, u32),
}

/// A decoded picture: a slice of the decoder's texture array. Holding it keeps the decoder from
/// reusing that slice.
pub struct Picture {
    _sample: IMFSample,
    pub texture: ID3D11Texture2D,
    pub slice: u32,
    pub visible: (u32, u32),
}

pub fn startup() -> Result<()> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.context("MFStartup")
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::H264 => MFVideoFormat_H264,
    }
}

/// The installed decoders for `codec`, best first.
fn find(codec: Codec) -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            None,
            &mut list,
            &mut count,
        )
        .context("MFTEnumEx")?;
    }
    let mut out = Vec::new();
    if !list.is_null() {
        for i in 0..count as usize {
            if let Some(a) = unsafe { (*list.add(i)).take() } {
                out.push(a);
            }
        }
        unsafe { CoTaskMemFree(Some(list as _)) };
    }
    Ok(out)
}

impl Decoder {
    pub fn new(device: &ID3D11Device, codec: Codec, (w, h): (u32, u32)) -> Result<Decoder> {
        let mut token = 0u32;
        let mut manager = None;
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }.context("MFCreateDXGIDeviceManager")?;
        let manager = manager.context("no device manager")?;
        unsafe { manager.ResetDevice(device, token) }.context("ResetDevice")?;

        let candidates = find(codec)?;
        if candidates.is_empty() {
            match codec {
                Codec::Hevc => bail!("no HEVC decoder: install \"HEVC Video Extensions\" from the Microsoft Store"),
                Codec::H264 => bail!("no H.264 decoder installed"),
            }
        }
        let mut last_err = None;
        for activate in candidates {
            match Self::open(&activate, &manager, codec, (w, h)) {
                Ok(mft) => return Ok(Decoder { mft, _manager: manager, codec, visible: (w, h) }),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap()).context("no decoder would decode on the GPU")
    }

    fn open(activate: &IMFActivate, manager: &IMFDXGIDeviceManager, codec: Codec, (w, h): (u32, u32)) -> Result<IMFTransform> {
        let mft: IMFTransform = unsafe { activate.ActivateObject() }.context("ActivateObject")?;
        unsafe {
            let attrs = mft.GetAttributes().context("decoder attributes")?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                bail!("decoder isn't D3D11-aware");
            }
            // Each picture out as soon as it's decoded.
            attrs.SetUINT32(&MF_LOW_LATENCY, 1).context("MF_LOW_LATENCY")?;
            match mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize) {
                Err(e) if e.code() == E_NOTIMPL => bail!("decoder can't use the GPU"),
                r => r.context("MFT_MESSAGE_SET_D3D_MANAGER")?,
            }

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            mft.SetInputType(0, &input, 0).context("SetInputType")?;
            set_output_nv12(&mft)?;

            let info = mft.GetOutputStreamInfo(0)?;
            if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                bail!("decoder doesn't output GPU textures");
            }
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(mft)
    }

    /// Decodes one Annex B frame; returns the newest picture that came out (normally this one).
    pub fn decode(&mut self, data: &[u8], time_100ns: i64) -> Result<Option<Picture>> {
        let sample = unsafe {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time_100ns)?;
            sample
        };
        let mut newest = None;
        match unsafe { self.mft.ProcessInput(0, &sample, 0) } {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                // Pictures waiting to come out first.
                newest = self.drain()?.or(newest);
                unsafe { self.mft.ProcessInput(0, &sample, 0) }.context("ProcessInput")?;
            }
            Err(e) => return Err(e).context("ProcessInput"),
        }
        Ok(self.drain()?.or(newest))
    }

    fn drain(&mut self) -> Result<Option<Picture>> {
        let mut newest = None;
        loop {
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(None),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = unsafe { self.mft.ProcessOutput(0, &mut out, &mut status) };
            let [o] = out;
            let sample = ManuallyDrop::into_inner(o.pSample);
            drop(ManuallyDrop::into_inner(o.pEvents));
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        newest = Some(self.picture(s)?);
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(newest),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // A new picture size: pick the output format again and read the size.
                    set_output_nv12(&self.mft)?;
                }
                Err(e) => return Err(e).context("ProcessOutput"),
            }
        }
    }

    fn picture(&mut self, sample: IMFSample) -> Result<Picture> {
        let buffer = unsafe { sample.GetBufferByIndex(0)? };
        let dxgi: IMFDXGIBuffer = buffer.cast().context("decoder output isn't a GPU texture")?;
        let mut raw = std::ptr::null_mut();
        unsafe { dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw) }.context("GetResource")?;
        let texture = unsafe { ID3D11Texture2D::from_raw(raw) };
        let slice = unsafe { dxgi.GetSubresourceIndex()? };
        if let Ok(t) = unsafe { self.mft.GetOutputCurrentType(0) } {
            self.visible = visible_size(&t).unwrap_or(self.visible);
        }
        Ok(Picture { _sample: sample, texture, slice, visible: self.visible })
    }
}

fn set_output_nv12(mft: &IMFTransform) -> Result<()> {
    for i in 0.. {
        let t = match unsafe { mft.GetOutputAvailableType(0, i) } {
            Ok(t) => t,
            Err(_) => break,
        };
        if unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFVideoFormat_NV12) {
            unsafe { mft.SetOutputType(0, &t, 0) }.context("SetOutputType")?;
            return Ok(());
        }
    }
    bail!("decoder has no NV12 output")
}

/// The picture's visible size: its display aperture if given, else its frame size.
fn visible_size(t: &IMFMediaType) -> Option<(u32, u32)> {
    let mut area = MFVideoArea::default();
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, size_of::<MFVideoArea>())
    };
    if unsafe { t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) }.is_ok() && area.Area.cx > 0 {
        return Some((area.Area.cx as u32, area.Area.cy as u32));
    }
    let size = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    Some(((size >> 32) as u32, size as u32))
}
