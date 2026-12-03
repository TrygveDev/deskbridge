//! H.264 / HEVC on the GPU's own encoder (NVENC, Quick Sync, AMF, as a Media Foundation
//! hardware MFT), fed D3D11 NV12 textures straight from the capture, tuned for latency: low
//! latency mode, no B-frames, constant bitrate, keyframes only when asked.
//!
//! Hardware MFTs are asynchronous: they say when they want input (`METransformNeedInput`) and
//! when output is ready (`METransformHaveOutput`). A thread of ours waits for those. Only one
//! frame is in the encoder at a time and frames waiting replace each other, so what goes out
//! is always the newest picture (as the Mac's `Feeder` does): queued, every frame would be
//! several frames old.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::{Codec, annexb};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

/// Where encoded frames go: (Annex B with parameter sets on keyframes, keyframe, capture µs).
pub type Sink = Box<dyn Fn(&[u8], bool, u64) + Send + Sync>;

/// An NV12 texture holding a converted picture. Frames share it by `Arc`; the capture writes
/// a new picture only into a texture nobody else holds.
pub struct Surface {
    pub texture: ID3D11Texture2D,
    pub view: windows::Win32::Graphics::Direct3D11::ID3D11VideoProcessorOutputView,
}

#[derive(Clone)]
pub struct Frame {
    pub surface: Arc<Surface>,
    pub capture_us: u64,
}

/// A frame given up on if its output hasn't come in this long (an encoder that wants more
/// than one frame before it outputs one; or one it dropped).
const STUCK: Duration = Duration::from_millis(100);

struct State {
    /// Inputs the encoder asked for and hasn't been given.
    credits: u32,
    /// The newest frame not yet given to the encoder.
    pending: Option<Frame>,
    /// Frames in the encoder, oldest first, and when each went in.
    in_flight: VecDeque<(Frame, Instant)>,
    /// The last frame captured: encoded again as a keyframe when one is asked for while the
    /// screen is still.
    last: Option<Frame>,
    force_key: bool,
    last_time: i64,
    /// Parameter sets from the last keyframe that had them, for keyframes that don't.
    params: Vec<u8>,
    stopped: bool,
}

struct Inner {
    mft: IMFTransform,
    api: ICodecAPI,
    events: IMFMediaEventGenerator,
    codec: Codec,
    fps: u32,
    state: Mutex<State>,
    sink: Sink,
    _manager: IMFDXGIDeviceManager,
}

// The MFT is asynchronous, so free-threaded; our calls into it are serialised by `state`.
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

pub struct Encoder {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
    done: Mutex<mpsc::Receiver<()>>,
    pub codec: Codec,
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::H264 => MFVideoFormat_H264,
    }
}

/// The hardware encoders for `codec` on our GPU (`luid`); if Windows can't say which GPU
/// they're on, all of them.
fn find(codec: Codec, luid: LUID) -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.context("no attributes")?;
        let mut blob = [0u8; size_of::<LUID>()];
        blob[..4].copy_from_slice(&luid.LowPart.to_le_bytes());
        blob[4..].copy_from_slice(&luid.HighPart.to_le_bytes());
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, &blob)?;
        if MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &attrs, &mut list, &mut count).is_err()
            || count == 0
        {
            if !list.is_null() {
                CoTaskMemFree(Some(list as _));
            }
            list = std::ptr::null_mut();
            count = 0;
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut count)
                .context("MFTEnumEx")?;
        }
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

fn name(a: &IMFActivate) -> String {
    let mut buf = [0u16; 256];
    let mut len = 0u32;
    match unsafe { a.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, Some(&mut len)) } {
        Ok(()) => String::from_utf16_lossy(&buf[..len as usize]),
        Err(_) => "an encoder".into(),
    }
}

fn set(api: &ICodecAPI, what: &GUID, v: VARIANT) -> windows::core::Result<()> {
    unsafe { api.SetValue(what, &v) }
}

impl Encoder {
    /// An encoder for `codec` on `device` (on the GPU `luid`); HEVC falls back to H.264 if
    /// there's no HEVC encoder (`codec` says which it is).
    pub fn new(
        device: &ID3D11Device,
        luid: LUID,
        codec: Codec,
        (width, height): (u32, u32),
        fps: u32,
        kbps: u32,
        sink: Sink,
    ) -> Result<Encoder> {
        let mut last_err = None;
        let codecs: &[Codec] = if codec == Codec::Hevc { &[Codec::Hevc, Codec::H264] } else { &[Codec::H264] };
        for &c in codecs {
            match Self::open(device, luid, c, (width, height), fps, kbps) {
                Ok((mft, manager, label)) => {
                    eprintln!("encoding {} {width}×{height} at {fps} fps, {kbps} kbps on {label}", c.name());
                    return Self::run(mft, manager, c, fps, sink);
                }
                Err(e) => {
                    eprintln!("no {} encoder: {e:#}", c.name());
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no encoder")))
    }

    fn open(
        device: &ID3D11Device,
        luid: LUID,
        codec: Codec,
        size: (u32, u32),
        fps: u32,
        kbps: u32,
    ) -> Result<(IMFTransform, IMFDXGIDeviceManager, String)> {
        let mut token = 0u32;
        let mut manager = None;
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }.context("MFCreateDXGIDeviceManager")?;
        let manager = manager.context("no device manager")?;
        unsafe { manager.ResetDevice(device, token) }.context("ResetDevice")?;
        let candidates = find(codec, luid)?;
        if candidates.is_empty() {
            bail!("this PC's GPU has no {} encoder", codec.name());
        }
        let mut last_err = None;
        for a in candidates {
            let label = name(&a);
            match Self::configure(&a, &manager, codec, size, fps, kbps) {
                Ok(mft) => return Ok((mft, manager, label)),
                Err(e) => {
                    eprintln!("{label}: {e:#}");
                    let _ = unsafe { a.ShutdownObject() };
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap())
    }

    fn configure(
        activate: &IMFActivate,
        manager: &IMFDXGIDeviceManager,
        codec: Codec,
        (w, h): (u32, u32),
        fps: u32,
        kbps: u32,
    ) -> Result<IMFTransform> {
        let mft: IMFTransform = unsafe { activate.ActivateObject() }.context("ActivateObject")?;
        unsafe {
            let attrs = mft.GetAttributes().context("encoder attributes")?;
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                bail!("not an asynchronous encoder");
            }
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).context("MF_TRANSFORM_ASYNC_UNLOCK")?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .context("the encoder can't take GPU textures")?;

            let api: ICodecAPI = mft.cast().context("no ICodecAPI")?;
            let bps = kbps.saturating_mul(1000);
            // What matters for latency; an encoder that can't, says so, and that's fine.
            let settings: [(&GUID, VARIANT, &str); 6] = [
                (&CODECAPI_AVLowLatencyMode, VARIANT::from(true), "low latency"),
                (&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32), "CBR"),
                (&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bps), "bitrate"),
                (&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32), "no B-frames"),
                // Keyframes when asked; a long interval as a backstop.
                (&CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps.saturating_mul(60)), "GOP size"),
                (&CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(33u32), "speed"),
            ];
            for (what, v, label) in settings {
                if let Err(e) = set(&api, what, v) {
                    eprintln!("encoder: left at its default: {label} ({e})");
                }
            }

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bps)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            let profile = match codec {
                Codec::H264 => eAVEncH264VProfile_High.0 as u32,
                Codec::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
            };
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
            set_colour(&out)?;
            mft.SetOutputType(0, &out, 0).context("SetOutputType")?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            input.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_colour(&input)?;
            mft.SetInputType(0, &input, 0).context("SetInputType")?;

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(mft)
    }

    fn run(mft: IMFTransform, manager: IMFDXGIDeviceManager, codec: Codec, fps: u32, sink: Sink) -> Result<Encoder> {
        let api: ICodecAPI = mft.cast()?;
        let events: IMFMediaEventGenerator = mft.cast().context("no event generator")?;
        let inner = Arc::new(Inner {
            mft,
            api,
            events,
            codec,
            fps: fps.max(1),
            state: Mutex::new(State {
                credits: 0,
                pending: None,
                in_flight: VecDeque::new(),
                last: None,
                force_key: true,
                last_time: 0,
                params: Vec::new(),
                stopped: false,
            }),
            sink,
            _manager: manager,
        });
        let (tx, done) = mpsc::channel();
        let me = inner.clone();
        let thread = std::thread::Builder::new()
            .name("host-encoder".into())
            .spawn(move || {
                crate::platform::winutil::raise_thread_priority("Capture");
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
                }
                me.events_loop();
                let _ = tx.send(());
            })
            .expect("spawn encoder");
        Ok(Encoder { inner, thread: Some(thread), done: Mutex::new(done), codec })
    }

    /// A new picture: encoded as soon as the encoder is free, unless a newer one comes first.
    pub fn push(&self, frame: Frame) {
        let mut s = self.inner.state.lock().unwrap();
        s.last = Some(frame.clone());
        s.pending = Some(frame);
        self.inner.feed(&mut s);
    }

    /// The next picture is a keyframe; if the screen is still, the last one is sent again now.
    pub fn request_keyframe(&self) {
        let mut s = self.inner.state.lock().unwrap();
        s.force_key = true;
        if s.pending.is_none() && s.in_flight.is_empty() {
            s.pending = s.last.clone();
        }
        self.inner.feed(&mut s);
    }

    pub fn set_bitrate(&self, kbps: u32) {
        let _s = self.inner.state.lock().unwrap();
        if let Err(e) = set(&self.inner.api, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(kbps.saturating_mul(1000))) {
            eprintln!("encoder: can't change the bitrate: {e}");
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        {
            let mut s = self.inner.state.lock().unwrap();
            s.stopped = true;
            s.pending = None;
            unsafe {
                let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }
        // Shutting the MFT down ends its event queue, and so our thread.
        if let Ok(shutdown) = self.inner.mft.cast::<IMFShutdown>() {
            let _ = unsafe { shutdown.Shutdown() };
        } else {
            let _ = unsafe { self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
        }
        if self.done.lock().unwrap().recv_timeout(Duration::from_secs(2)).is_ok() {
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        } else {
            eprintln!("encoder: its thread didn't finish; leaving it");
        }
    }
}

/// BT.709, limited range: what the capture converts to and the viewers expect.
unsafe fn set_colour(t: &IMFMediaType) -> Result<()> {
    unsafe {
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    }
    Ok(())
}

impl Inner {
    /// Gives the encoder the waiting frame, if it wants one and isn't busy with another.
    fn feed(&self, s: &mut State) {
        if s.stopped || s.credits == 0 || s.pending.is_none() {
            return;
        }
        if let Some((_, at)) = s.in_flight.front() {
            if at.elapsed() < STUCK {
                return;
            }
            s.in_flight.pop_front();
        }
        let frame = s.pending.take().expect("checked above");
        if s.force_key {
            if let Err(e) = set(&self.api, &CODECAPI_AVEncVideoForceKeyFrame, VARIANT::from(1u32)) {
                eprintln!("encoder: can't force a keyframe: {e}");
            }
            s.force_key = false;
        }
        // Timestamps carry the capture time through the encoder (100 ns units), always rising.
        let time = (frame.capture_us as i64 * 10).max(s.last_time + 1);
        s.last_time = time;
        match unsafe { self.input(&frame.surface.texture, time) } {
            Ok(()) => {
                s.credits -= 1;
                s.in_flight.push_back((frame, Instant::now()));
            }
            Err(e) => {
                eprintln!("encoder: ProcessInput: {e:#}");
                s.force_key = true;
            }
        }
    }

    unsafe fn input(&self, texture: &ID3D11Texture2D, time: i64) -> Result<()> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)?;
            if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
                buffer.SetCurrentLength(b2.GetContiguousLength()?)?;
            }
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(10_000_000 / self.fps as i64)?;
            self.mft.ProcessInput(0, &sample, 0)?;
        }
        Ok(())
    }

    fn events_loop(&self) {
        let mut out = Vec::new();
        loop {
            let event = match unsafe { self.events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) } {
                Ok(e) => e,
                Err(e) => {
                    if e.code() != MF_E_SHUTDOWN {
                        eprintln!("encoder: {e}");
                    }
                    return;
                }
            };
            let kind = unsafe { event.GetType() }.unwrap_or(0);
            if kind == METransformNeedInput.0 as u32 {
                let mut s = self.state.lock().unwrap();
                s.credits += 1;
                self.feed(&mut s);
            } else if kind == METransformHaveOutput.0 as u32 {
                let got = {
                    let mut s = self.state.lock().unwrap();
                    match unsafe { self.output(&mut out, &mut s) } {
                        Ok(got) => got,
                        Err(e) => {
                            eprintln!("encoder: ProcessOutput: {e:#}");
                            s.force_key = true;
                            None
                        }
                    }
                };
                if let Some((key, capture_us)) = got {
                    (self.sink)(&out, key, capture_us);
                }
                // Sent: the next frame may go in.
                let mut s = self.state.lock().unwrap();
                if got.is_some() {
                    s.in_flight.pop_front();
                }
                self.feed(&mut s);
            } else if kind == METransformDrainComplete.0 as u32 && self.state.lock().unwrap().stopped {
                return;
            }
        }
    }

    /// Takes the encoded frame out into `out` (Annex B, parameter sets in front of keyframes):
    /// whether it's a keyframe, and its capture time. None if there was nothing.
    unsafe fn output(&self, out: &mut Vec<u8>, s: &mut State) -> Result<Option<(bool, u64)>> {
        unsafe {
            let info = self.mft.GetOutputStreamInfo(0)?;
            let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;
            let ours = if info.dwFlags & provides == 0 {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 20))?)?;
                Some(sample)
            } else {
                None
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(ours),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.mft.ProcessOutput(0, &mut buffers, &mut status);
            let [b] = buffers;
            let sample = ManuallyDrop::into_inner(b.pSample);
            drop(ManuallyDrop::into_inner(b.pEvents));
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            }
            let Some(sample) = sample else { return Ok(None) };
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(ptr, len as usize);
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0
                || annexb::is_keyframe(self.codec, data);
            out.clear();
            if key {
                if annexb::has_sps(self.codec, data) {
                    s.params = annexb::parameter_sets(self.codec, data);
                } else {
                    if s.params.is_empty() {
                        s.params = self.sequence_header();
                    }
                    out.extend_from_slice(&s.params);
                }
            }
            out.extend_from_slice(data);
            let _ = buffer.Unlock();
            let capture_us = (sample.GetSampleTime().unwrap_or(0) / 10).max(0) as u64;
            Ok(Some((key, capture_us)))
        }
    }

    /// The parameter sets the encoder's output type carries (Annex B), if any.
    fn sequence_header(&self) -> Vec<u8> {
        unsafe {
            let Ok(t) = self.mft.GetOutputCurrentType(0) else { return Vec::new() };
            let Ok(size) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else { return Vec::new() };
            let mut blob = vec![0u8; size as usize];
            if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None).is_err() {
                return Vec::new();
            }
            annexb::parameter_sets(self.codec, &blob)
        }
    }
}
