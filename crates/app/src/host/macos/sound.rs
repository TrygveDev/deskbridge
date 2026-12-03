//! The Mac's sound: ScreenCaptureKit hands over everything the Mac plays as PCM; this turns it
//! into 16-bit interleaved stereo for the wire. And, while the PC plays it, the Mac's own
//! speakers can be muted (capture takes the sound before the output's mute or volume).

use std::ffi::c_void;
use std::mem::size_of;

use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer};

const FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLAG_FLOAT: u32 = 1;
const FLAG_NON_INTERLEAVED: u32 = 1 << 5;
const ASSURE_16_BYTE_ALIGNMENT: u32 = 1;

/// An AudioBufferList with room for several buffers (one per channel when not interleaved).
#[repr(C)]
struct Buffers {
    count: u32,
    buffers: [AudioBuffer; 8],
}

/// Appends the sample's sound to `out` as interleaved 16-bit stereo. False if it isn't PCM.
pub fn append_pcm(sample: &CMSampleBuffer, out: &mut Vec<i16>) -> bool {
    unsafe {
        let Some(format) = sample.format_description() else { return false };
        let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(&format);
        let Some(asbd) = asbd.as_ref() else { return false };
        if asbd.mFormatID != FORMAT_LINEAR_PCM || asbd.mChannelsPerFrame == 0 {
            return false;
        }
        let float = asbd.mFormatFlags & FLAG_FLOAT != 0;
        let planar = asbd.mFormatFlags & FLAG_NON_INTERLEAVED != 0;
        let bytes = (asbd.mBitsPerChannel / 8) as usize;
        if !matches!((float, bytes), (true, 4) | (false, 2)) {
            return false;
        }
        let channels = asbd.mChannelsPerFrame as usize;

        let mut list = Buffers {
            count: 0,
            buffers: [AudioBuffer { mNumberChannels: 0, mDataByteSize: 0, mData: std::ptr::null_mut() }; 8],
        };
        // The list's size must be exactly what the sample needs: macOS 27 refuses a larger one
        // (kCMSampleBufferError_ArrayTooSmall).
        let mut needed = 0usize;
        let status = sample.audio_buffer_list_with_retained_block_buffer(
            &mut needed,
            std::ptr::null_mut(),
            0,
            None,
            None,
            ASSURE_16_BYTE_ALIGNMENT,
            std::ptr::null_mut(),
        );
        if status != 0 || needed == 0 || needed > size_of::<Buffers>() {
            return false;
        }
        let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
        let status = sample.audio_buffer_list_with_retained_block_buffer(
            std::ptr::null_mut(),
            &mut list as *mut Buffers as *mut AudioBufferList,
            needed,
            None,
            None,
            ASSURE_16_BYTE_ALIGNMENT,
            &mut block,
        );
        // Holds the memory the buffers point into, until the end of this function.
        let _block = std::ptr::NonNull::new(block).map(|b| CFRetained::from_raw(b));
        if status != 0 || list.count == 0 {
            return false;
        }
        let buffers = &list.buffers[..(list.count as usize).min(8)];
        let read = |data: *const c_void, i: usize| -> f32 {
            if float {
                *(data as *const f32).add(i)
            } else {
                *(data as *const i16).add(i) as f32 / 32768.0
            }
        };
        let to_i16 = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0) as i16;
        if planar {
            let frames = buffers[0].mDataByteSize as usize / bytes;
            let left = buffers[0].mData as *const c_void;
            let right = buffers.get(1).map(|b| b.mData as *const c_void).unwrap_or(left);
            if left.is_null() || right.is_null() {
                return false;
            }
            out.reserve(frames * 2);
            for i in 0..frames {
                out.push(to_i16(read(left, i)));
                out.push(to_i16(read(right, i)));
            }
        } else {
            let data = buffers[0].mData as *const c_void;
            if data.is_null() {
                return false;
            }
            let frames = buffers[0].mDataByteSize as usize / bytes / channels;
            out.reserve(frames * 2);
            for i in 0..frames {
                let l = read(data, i * channels);
                let r = if channels > 1 { read(data, i * channels + 1) } else { l };
                out.push(to_i16(l));
                out.push(to_i16(r));
            }
        }
        true
    }
}

// CoreAudio's property calls, for muting the default output.
#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
}

const SYSTEM_OBJECT: u32 = 1;
const fn fourcc(b: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*b)
}

fn get_u32(object: u32, address: &Address) -> Option<u32> {
    let mut v = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(object, address, 0, std::ptr::null(), &mut size, &mut v as *mut u32 as *mut c_void)
    };
    (status == 0).then_some(v)
}

fn set_u32(object: u32, address: &Address, v: u32) -> bool {
    let size = size_of::<u32>() as u32;
    let status =
        unsafe { AudioObjectSetPropertyData(object, address, 0, std::ptr::null(), size, &v as *const u32 as *const c_void) };
    status == 0
}

const MUTE: Address = Address { selector: fourcc(b"mute"), scope: fourcc(b"outp"), element: 0 };

/// The Mac's speakers (its default output) muted; unmuted again when dropped, unless they
/// were muted already.
pub struct Mute {
    device: u32,
    was_muted: bool,
}

impl Mute {
    pub fn new() -> Option<Mute> {
        let default_output = Address { selector: fourcc(b"dOut"), scope: fourcc(b"glob"), element: 0 };
        let device = get_u32(SYSTEM_OBJECT, &default_output).filter(|&d| d != 0)?;
        let was_muted = get_u32(device, &MUTE)? != 0;
        if !set_u32(device, &MUTE, 1) {
            eprintln!("the Mac's output can't be muted (it has no mute control)");
            return None;
        }
        Some(Mute { device, was_muted })
    }
}

impl Drop for Mute {
    fn drop(&mut self) {
        if !self.was_muted {
            set_u32(self.device, &MUTE, 0);
        }
    }
}
