//! The picture: a thread decodes frames as they arrive with VideoToolbox (the media engine,
//! real-time, no reordering) into IOSurface-backed pixel buffers, and keeps the newest for the
//! window, which gpui draws as a surface the next time the screen refreshes.
//!
//! Frames come as Annex B with the parameter sets in front of every keyframe; VideoToolbox
//! wants a format description made from those sets and length-prefixed NAL units. A keyframe
//! with different sets (a new stream, a new size) makes a new session.
//!
//! gpui's Metal renderer draws only bi-planar 4:2:0 full-range buffers ('420f') and converts
//! them with the BT.601 matrix; the Mac encodes BT.709, so the decoder's pixel transfer is
//! asked for BT.601 output.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets, kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    kCVImageBufferYCbCrMatrix_ITU_R_601_4, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord, VTDecompressionSession,
    VTSessionSetProperty, kVTDecompressionPropertyKey_PixelTransferProperties, kVTDecompressionPropertyKey_RealTime,
    kVTPixelTransferPropertyKey_DestinationYCbCrMatrix,
};
use proto::Codec;
use proto::annexb;
use proto::video::Frame;

use crate::viewer::state::{Job, NEED_KEYFRAME, Shared};

/// A decoded picture. Pixel buffers are reference counted and fine to hand between threads.
struct Picture {
    buffer: CFRetained<CVImageBuffer>,
    capture_us: u64,
    /// Counted as shown (the window drew it at least once).
    shown: bool,
}

unsafe impl Send for Picture {}

/// The newest picture, for the window.
static NEWEST: Mutex<Option<Picture>> = Mutex::new(None);

pub fn spawn(shared: Arc<Shared>) -> Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("decoder".into())
        .spawn(move || {
            super::window::raise_thread_priority();
            run(&shared, rx)
        })
        .expect("spawn decoder");
    tx
}

/// The picture to draw now (counting it as shown the first time), if there is one.
pub fn current(shared: &Shared) -> Option<CFRetained<CVImageBuffer>> {
    let mut newest = NEWEST.lock().unwrap();
    let p = newest.as_mut()?;
    if CVPixelBufferGetPixelFormatType(&p.buffer) != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
        // gpui's renderer takes nothing else (it asserts); this decoder never gave one.
        return None;
    }
    if !p.shown {
        p.shown = true;
        let c = &shared.counters;
        c.presented.fetch_add(1, Ordering::Relaxed);
        if let Some(l) = shared.latency_us(p.capture_us).filter(|l| *l < 5_000_000) {
            c.latency_us.fetch_add(l, Ordering::Relaxed);
            c.latency_max_us.fetch_max(l, Ordering::Relaxed);
            c.latency_n.fetch_add(1, Ordering::Relaxed);
        }
    }
    Some(p.buffer.clone())
}

fn run(shared: &Shared, rx: Receiver<Job>) {
    let mut decoder: Option<Decoder> = None;
    loop {
        let Ok(first) = rx.recv() else { return };
        // Everything waiting, in order (later frames need the earlier ones); only the newest
        // picture is shown.
        let mut newest: Option<(CFRetained<CVImageBuffer>, u64)> = None;
        let mut stopped = false;
        let mut job = Some(first);
        while let Some(j) = job {
            match j {
                Job::Start { .. } => decoder = None,
                Job::Stop => {
                    decoder = None;
                    newest = None;
                    stopped = true;
                }
                Job::Frame(f) => {
                    if let Some(p) = decode(shared, &mut decoder, &f) {
                        newest = Some((p, f.capture_us));
                    }
                }
            }
            job = match rx.try_recv() {
                Ok(j) => Some(j),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            };
        }
        if let Some((buffer, capture_us)) = newest {
            let size = (CVPixelBufferGetWidth(&buffer), CVPixelBufferGetHeight(&buffer));
            super::window::set_picture_size(size.0 as u32, size.1 as u32);
            *NEWEST.lock().unwrap() = Some(Picture { buffer, capture_us, shown: false });
            shared.wake();
        } else if stopped {
            *NEWEST.lock().unwrap() = None;
            shared.wake();
        }
    }
}

/// Decodes one frame; its picture if one came out.
fn decode(shared: &Shared, decoder: &mut Option<Decoder>, f: &Frame) -> Option<CFRetained<CVImageBuffer>> {
    let (params, avcc) = split(f.codec, &f.data);
    if has_all_sets(f.codec, &params) && decoder.as_ref().is_none_or(|d| d.codec != f.codec || d.params != params) {
        *decoder = None;
        match Decoder::new(f.codec, params) {
            Ok(d) => *decoder = Some(d),
            Err(e) => {
                eprintln!("decoder: {e}");
                NEED_KEYFRAME.store(true, Ordering::Relaxed);
                return None;
            }
        }
    }
    let Some(d) = decoder.as_mut().filter(|d| d.codec == f.codec) else {
        // Nothing to decode with until a keyframe brings the parameter sets.
        NEED_KEYFRAME.store(true, Ordering::Relaxed);
        return None;
    };
    if avcc.is_empty() {
        return None;
    }
    let t = Instant::now();
    let result = d.decode(&avcc);
    shared.counters.decode_us.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
    match result {
        Ok(p) => p,
        Err(status) => {
            // A frame it can't take (corrupt, or references lost): start over at a keyframe.
            eprintln!("decode: VideoToolbox error {status}");
            *decoder = None;
            NEED_KEYFRAME.store(true, Ordering::Relaxed);
            None
        }
    }
}

fn nal_type(codec: Codec, nal: &[u8]) -> u8 {
    let b = nal.first().copied().unwrap_or(0);
    match codec {
        Codec::H264 => b & 0x1f,
        Codec::Hevc => (b >> 1) & 0x3f,
    }
}

/// A parameter set (H.264 SPS, PPS, SPS extension; HEVC VPS, SPS, PPS).
fn is_parameter_set(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => matches!(t, 7 | 8 | 13),
        Codec::Hevc => matches!(t, 32..=34),
    }
}

fn is_delimiter(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => t == 9,
        Codec::Hevc => t == 35,
    }
}

/// Enough parameter sets for a format description.
fn has_all_sets(codec: Codec, params: &[Vec<u8>]) -> bool {
    let has = |t: u8| params.iter().any(|p| nal_type(codec, p) == t);
    match codec {
        Codec::H264 => has(7) && has(8),
        Codec::Hevc => has(32) && has(33) && has(34),
    }
}

/// An Annex B frame as its parameter sets, and the rest as 4-byte length-prefixed NAL units.
fn split(codec: Codec, frame: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut params = Vec::new();
    let mut avcc = Vec::with_capacity(frame.len() + 16);
    for nal in annexb::nal_units(frame) {
        // Trailing zero bytes belong to the next start code, not to this unit.
        let mut end = nal.len();
        while end > 1 && nal[end - 1] == 0 {
            end -= 1;
        }
        let nal = &nal[..end];
        if nal.is_empty() {
            continue;
        }
        let t = nal_type(codec, nal);
        if is_parameter_set(codec, t) {
            params.push(nal.to_vec());
        } else if !is_delimiter(codec, t) {
            avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            avcc.extend_from_slice(nal);
        }
    }
    (params, avcc)
}

/// Where the output callback leaves its picture; boxed so its address stays put.
struct Output {
    picture: Mutex<Option<CFRetained<CVImageBuffer>>>,
    error: AtomicI32,
}

struct Decoder {
    codec: Codec,
    /// The parameter sets the session was made for.
    params: Vec<Vec<u8>>,
    format: CFRetained<CMFormatDescription>,
    session: CFRetained<VTDecompressionSession>,
    output: Box<Output>,
}

fn set(session: &VTDecompressionSession, key: &CFString, value: &CFType) -> i32 {
    unsafe { VTSessionSetProperty(session, key, Some(value)) }
}

impl Decoder {
    fn new(codec: Codec, params: Vec<Vec<u8>>) -> Result<Decoder, String> {
        let format = format_description(codec, &params)?;
        let output = Box::new(Output { picture: Mutex::new(None), error: AtomicI32::new(0) });
        let record = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(output_callback),
            decompressionOutputRefCon: &*output as *const Output as *mut c_void,
        };
        // What gpui's renderer draws: '420f', on an IOSurface Metal can read.
        let attributes = unsafe {
            let format_type = CFNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange as i32);
            let surface = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
            let yes = CFBoolean::new(true);
            CFDictionary::<CFString, CFType>::from_slices(
                &[kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey],
                &[format_type.as_ref(), surface.as_ref(), yes.as_ref()],
            )
        };
        let mut raw: *mut VTDecompressionSession = std::ptr::null_mut();
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                &format,
                None,
                Some(attributes.as_opaque()),
                &record,
                NonNull::from(&mut raw),
            )
        };
        if status != 0 || raw.is_null() {
            return Err(format!("couldn't start the {} decoder (VideoToolbox error {status})", codec.name()));
        }
        let session = unsafe { CFRetained::from_raw(NonNull::new_unchecked(raw)) };
        unsafe {
            set(&session, kVTDecompressionPropertyKey_RealTime, CFBoolean::new(true).as_ref());
            // BT.601 out, which is what gpui's shader assumes.
            let transfer = CFDictionary::<CFString, CFType>::from_slices(
                &[kVTPixelTransferPropertyKey_DestinationYCbCrMatrix],
                &[kCVImageBufferYCbCrMatrix_ITU_R_601_4.as_ref()],
            );
            set(&session, kVTDecompressionPropertyKey_PixelTransferProperties, transfer.as_ref());
        }
        eprintln!("decoder: {} on VideoToolbox", codec.name());
        Ok(Decoder { codec, params, format, session, output })
    }

    /// Decodes one access unit (length-prefixed NAL units). Its picture, if one came out; the
    /// VideoToolbox status if it failed.
    fn decode(&mut self, avcc: &[u8]) -> Result<Option<CFRetained<CVImageBuffer>>, i32> {
        let len = avcc.len();
        unsafe {
            let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
            let status = CMBlockBuffer::create_with_memory_block(
                None,
                std::ptr::null_mut(),
                len,
                None,
                std::ptr::null(),
                0,
                len,
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            );
            if status != 0 || block.is_null() {
                return Err(status);
            }
            let block = CFRetained::from_raw(NonNull::new_unchecked(block));
            let status = CMBlockBuffer::replace_data_bytes(NonNull::new_unchecked(avcc.as_ptr() as *mut c_void), &block, 0, len);
            if status != 0 {
                return Err(status);
            }
            let mut sample: *mut CMSampleBuffer = std::ptr::null_mut();
            let sizes = [len];
            let status = CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&self.format),
                1,
                0,
                std::ptr::null(),
                1,
                sizes.as_ptr(),
                NonNull::from(&mut sample),
            );
            if status != 0 || sample.is_null() {
                return Err(status);
            }
            let sample = CFRetained::from_raw(NonNull::new_unchecked(sample));
            // Synchronous: the callback has run when this returns (and the wait makes sure,
            // and pushes out anything held back).
            let mut info = VTDecodeInfoFlags(0);
            let status = self.session.decode_frame(&sample, VTDecodeFrameFlags(0), std::ptr::null_mut(), &mut info);
            self.session.wait_for_asynchronous_frames();
            if status != 0 {
                return Err(status);
            }
        }
        let error = self.output.error.swap(0, Ordering::Relaxed);
        if error != 0 {
            return Err(error);
        }
        Ok(self.output.picture.lock().unwrap().take())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            // Finish what's in flight (the callback uses `output`), then shut down.
            self.session.wait_for_asynchronous_frames();
            self.session.invalidate();
        }
    }
}

/// A format description from the stream's parameter sets.
fn format_description(codec: Codec, params: &[Vec<u8>]) -> Result<CFRetained<CMFormatDescription>, String> {
    let pointers: Vec<NonNull<u8>> = params.iter().map(|p| NonNull::from(&p[0])).collect();
    let sizes: Vec<usize> = params.iter().map(|p| p.len()).collect();
    let mut out: *const CMFormatDescription = std::ptr::null();
    let status = unsafe {
        let pointers = NonNull::new_unchecked(pointers.as_ptr() as *mut NonNull<u8>);
        let sizes = NonNull::new_unchecked(sizes.as_ptr() as *mut usize);
        match codec {
            Codec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                params.len(),
                pointers,
                sizes,
                4,
                NonNull::from(&mut out),
            ),
            Codec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                None,
                params.len(),
                pointers,
                sizes,
                4,
                None,
                NonNull::from(&mut out),
            ),
        }
    };
    if status != 0 || out.is_null() {
        return Err(format!("the stream's {} parameter sets were refused (error {status})", codec.name()));
    }
    Ok(unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CMFormatDescription)) })
}

unsafe extern "C-unwind" fn output_callback(
    refcon: *mut c_void,
    _source_refcon: *mut c_void,
    status: i32,
    _flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _pts: CMTime,
    _duration: CMTime,
) {
    if refcon.is_null() {
        return;
    }
    let output = unsafe { &*(refcon as *const Output) };
    if status != 0 {
        output.error.store(status, Ordering::Relaxed);
        return;
    }
    // No image: the frame was dropped (not an error).
    if let Some(image) = NonNull::new(image) {
        *output.picture.lock().unwrap() = Some(unsafe { CFRetained::retain(image) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_into_sets_and_length_prefixed_units() {
        // SPS, PPS, AUD, IDR slice; the last start code is a 3-byte one.
        let frame = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x65, 9, 8, 7,
        ];
        let (params, avcc) = split(Codec::H264, &frame);
        assert_eq!(params, vec![vec![0x67, 1, 2], vec![0x68, 3]]);
        assert!(has_all_sets(Codec::H264, &params));
        assert_eq!(avcc, vec![0, 0, 0, 4, 0x65, 9, 8, 7]);
        // HEVC: VPS, SPS, PPS present.
        let hevc = [0, 0, 1, 0x40, 1, 0, 0, 1, 0x42, 1, 0, 0, 1, 0x44, 1, 0, 0, 1, 0x26, 1, 5];
        let (params, avcc) = split(Codec::Hevc, &hevc);
        assert!(has_all_sets(Codec::Hevc, &params));
        assert_eq!(avcc, vec![0, 0, 0, 3, 0x26, 1, 5]);
    }
}
