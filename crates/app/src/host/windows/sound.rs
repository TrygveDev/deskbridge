//! This PC's sound for the viewer: WASAPI loopback of the default output (what you'd hear),
//! turned into 48 kHz stereo 16-bit and sent in the small chunks the packetizer wants.
//!
//! Loopback only delivers while something plays; in between the viewer's sound queue would
//! run dry and grow its cushion (more delay). So a silent stream of our own keeps the device
//! running, and loopback delivers silence then.
//!
//! "Mute this PC" mutes the default output (its endpoint volume) while streaming, and puts
//! back how it was after.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::audio::SAMPLE_RATE;
use proto::host::HostSession;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::*;

/// How a device's samples are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    F32,
    I16,
    /// 32-bit integer (24-bit audio padded to 32 included).
    I32,
}

/// The device's mix (any rate, channel count and sample type) to 48 kHz interleaved stereo
/// i16, by linear interpolation, carrying its place across packets.
pub struct Converter {
    format: Format,
    channels: usize,
    /// Input frames per output frame.
    step: f64,
    /// Where the next output frame falls between `prev` (0) and the next input frame (1).
    t: f64,
    prev: Option<[f32; 2]>,
}

impl Converter {
    pub fn new(format: Format, channels: usize, rate: u32) -> Converter {
        Converter { format, channels: channels.max(1), step: rate as f64 / SAMPLE_RATE as f64, t: 0.0, prev: None }
    }

    fn sample(&self, data: &[u8], i: usize) -> f32 {
        match self.format {
            Format::F32 => f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap()),
            Format::I16 => i16::from_le_bytes([data[i * 2], data[i * 2 + 1]]) as f32 / 32768.0,
            Format::I32 => i32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap()) as f32 / 2_147_483_648.0,
        }
    }

    fn bytes_per_sample(&self) -> usize {
        match self.format {
            Format::I16 => 2,
            Format::F32 | Format::I32 => 4,
        }
    }

    /// One input frame as stereo: front left and right (a mono one on both), with a surround
    /// mix's centre, back and side channels folded in (Windows' order: FL FR FC LFE BL BR SL
    /// SR). The low-frequency channel is left out.
    fn stereo(&self, data: &[u8], frame: usize) -> [f32; 2] {
        let at = frame * self.channels;
        let ch = |i: usize| self.sample(data, at + i);
        if self.channels == 1 {
            let v = ch(0);
            return [v, v];
        }
        let (mut l, mut r) = (ch(0), ch(1));
        const FOLD: f32 = 0.707;
        if self.channels >= 3 {
            l += ch(2) * FOLD;
            r += ch(2) * FOLD;
        }
        for pair in [4, 6] {
            if self.channels >= pair + 2 {
                l += ch(pair) * FOLD;
                r += ch(pair + 1) * FOLD;
            }
        }
        [l, r]
    }

    /// Converts `frames` frames of the device's format in `data`, appending to `out`.
    pub fn push(&mut self, data: &[u8], frames: usize, out: &mut Vec<i16>) {
        let frames = frames.min(data.len() / (self.bytes_per_sample() * self.channels));
        let to_i16 = |v: f32| (v * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        for f in 0..frames {
            let cur = self.stereo(data, f);
            let Some(prev) = self.prev else {
                self.prev = Some(cur);
                continue;
            };
            while self.t < 1.0 {
                let t = self.t as f32;
                out.push(to_i16(prev[0] + (cur[0] - prev[0]) * t));
                out.push(to_i16(prev[1] + (cur[1] - prev[1]) * t));
                self.t += self.step;
            }
            self.t -= 1.0;
            self.prev = Some(cur);
        }
    }

    /// `frames` frames of silence (the device said its packet was silent).
    pub fn push_silence(&mut self, frames: usize, out: &mut Vec<i16>) {
        let zeros = vec![0u8; frames * self.bytes_per_sample() * self.channels];
        self.push(&zeros, frames, out);
    }
}

struct Mix(*mut WAVEFORMATEX);
impl Drop for Mix {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
    }
}

/// The sample format of a mix format.
unsafe fn format_of(m: *const WAVEFORMATEX) -> Result<Format> {
    unsafe {
        let w = &*m;
        let sub = if w.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16 {
            Some(std::ptr::addr_of!((*(m as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned())
        } else {
            None
        };
        let (tag, bits) = (w.wFormatTag, w.wBitsPerSample);
        let float = w.wFormatTag == WAVE_FORMAT_IEEE_FLOAT as u16 || sub == Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
        let pcm = w.wFormatTag == WAVE_FORMAT_PCM as u16 || sub == Some(KSDATAFORMAT_SUBTYPE_PCM);
        Ok(match (float, pcm, w.wBitsPerSample) {
            (true, _, 32) => Format::F32,
            (_, true, 16) => Format::I16,
            (_, true, 32) => Format::I32,
            _ => bail!("unsupported mix format (tag {tag:#x}, {bits} bits)"),
        })
    }
}

fn device_id(device: &IMMDevice) -> String {
    unsafe {
        match device.GetId() {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }
            Err(_) => String::new(),
        }
    }
}

/// Microseconds since a QPC position in 100 ns units (what WASAPI stamps packets with).
fn age_us(qpc_100ns: u64) -> u64 {
    super::qpc_now_100ns().saturating_sub(qpc_100ns) / 10
}

/// Sends this PC's sound while it lives.
pub struct Loopback {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Loopback {
    pub fn start(session: HostSession) -> Loopback {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("host-sound".into())
            .spawn(move || {
                crate::platform::winutil::raise_thread_priority("Pro Audio");
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                while !s.load(Ordering::Relaxed) {
                    if let Err(e) = capture(&session, &s) {
                        eprintln!("sound: {e:#}");
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
            })
            .expect("spawn sound capture");
        Loopback { stop, thread: Some(thread) }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Captures until told to stop, the default output changes, or something fails.
fn capture(session: &HostSession, stop: &AtomicBool) -> Result<()> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("audio devices")?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).context("no sound output")?;
        let id = device_id(&device);

        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("audio client")?;
        let mix = Mix(client.GetMixFormat().context("mix format")?);
        let format = format_of(mix.0)?;
        let (channels, rate) = ((*mix.0).nChannels as usize, (*mix.0).nSamplesPerSec);
        // 100 ms of buffer (100 ns units): room to spare, we read every few ms.
        client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 1_000_000, 0, mix.0, None)
            .context("open loopback capture")?;
        let cap: IAudioCaptureClient = client.GetService()?;

        // The silent stream that keeps the device running.
        let silent: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        silent.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, mix.0, None).context("open silent output")?;
        let render: IAudioRenderClient = silent.GetService()?;
        let silent_size = silent.GetBufferSize()?;
        let top_up = || -> Result<()> {
            let free = silent_size - silent.GetCurrentPadding()?;
            if free > 0 {
                render.GetBuffer(free)?;
                render.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
            Ok(())
        };
        top_up()?;
        silent.Start()?;
        client.Start()?;
        eprintln!("sound: capturing the default output ({rate} Hz, {channels} ch, {format:?})");

        let mut conv = Converter::new(format, channels, rate);
        let mut out: Vec<i16> = Vec::with_capacity(4096);
        let mut checked = Instant::now();
        let result = (|| -> Result<()> {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(2));
                if checked.elapsed() > Duration::from_secs(1) {
                    checked = Instant::now();
                    let now = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok();
                    if now.map(|d| device_id(&d)).as_deref() != Some(id.as_str()) {
                        return Ok(()); // the default output changed: start over on the new one
                    }
                }
                top_up()?;
                out.clear();
                let mut first_us = None;
                while cap.GetNextPacketSize()? > 0 {
                    let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                    cap.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                    if first_us.is_none() {
                        first_us = Some(super::super::now_us().saturating_sub(age_us(qpc)));
                    }
                    let n = frames as usize;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        conv.push_silence(n, &mut out);
                    } else {
                        let bytes = std::slice::from_raw_parts(data, n * (*mix.0).nBlockAlign as usize);
                        conv.push(bytes, n, &mut out);
                    }
                    cap.ReleaseBuffer(frames)?;
                }
                if let Some(us) = first_us
                    && !out.is_empty()
                {
                    session.send_audio(&out, us);
                }
            }
            Ok(())
        })();
        let _ = client.Stop();
        let _ = silent.Stop();
        result
    }
}

/// The default output muted while this lives; as it was after.
pub struct Mute {
    volume: IAudioEndpointVolume,
    was_muted: bool,
}

// Made and dropped on the host's control thread, kept between calls in a mutex.
unsafe impl Send for Mute {}

impl Mute {
    pub fn new() -> Option<Mute> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            let was_muted = volume.GetMute().ok()?.as_bool();
            if !was_muted {
                volume.SetMute(true, std::ptr::null()).ok()?;
                eprintln!("sound: muted this PC's speakers while streaming");
            }
            Some(Mute { volume, was_muted })
        }
    }
}

impl Drop for Mute {
    fn drop(&mut self) {
        if !self.was_muted {
            unsafe {
                let _ = self.volume.SetMute(false, std::ptr::null());
            }
            eprintln!("sound: unmuted this PC's speakers");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proto::audio::CHANNELS;

    fn f32_bytes(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn same_rate_stereo_passes_through() {
        let mut c = Converter::new(Format::F32, 2, 48_000);
        let input: Vec<f32> = (0..200).map(|i| (i as f32 / 200.0) - 0.5).collect();
        let mut out = Vec::new();
        c.push(&f32_bytes(&input), 100, &mut out);
        // One frame behind (it interpolates towards the next), otherwise the same.
        assert_eq!(out.len(), 99 * CHANNELS);
        for (o, i) in out.iter().zip(&input) {
            assert!((*o as f32 / 32767.0 - i).abs() < 1e-3);
        }
    }

    #[test]
    fn resamples_44k1_to_48k_in_pieces() {
        let rate = 44_100;
        let tone = |i: usize| (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / rate as f32).sin() * 0.5;
        let frames = rate as usize; // one second
        let input: Vec<i16> = (0..frames).flat_map(|i| {
            let v = (tone(i) * 32767.0) as i16;
            [v, v]
        }).collect();
        let bytes: Vec<u8> = input.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut c = Converter::new(Format::I16, 2, rate);
        let mut out = Vec::new();
        // In uneven packets, as a device hands them over.
        let mut at = 0;
        for (k, n) in [441usize, 7, 1000, 13].iter().cycle().enumerate() {
            let n = (*n).min(frames - at);
            c.push(&bytes[at * 4..(at + n) * 4], n, &mut out);
            at += n;
            if at >= frames || k > 100_000 {
                break;
            }
        }
        let got = out.len() / CHANNELS;
        assert!((47_990..=48_000).contains(&got), "{got} frames");
        // Still a 440 Hz tone at the new rate.
        let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((16_000..=16_500).contains(&peak), "peak {peak}");
        for i in (100..got).step_by(997) {
            let want = (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin() * 0.5;
            let have = out[i * 2] as f32 / 32767.0;
            assert!((want - have).abs() < 0.02, "frame {i}: {have} vs {want}");
        }
    }

    #[test]
    fn mono_and_surround_become_stereo() {
        let mut c = Converter::new(Format::F32, 1, 48_000);
        let mut out = Vec::new();
        c.push(&f32_bytes(&[0.25, 0.25, 0.25]), 3, &mut out);
        assert!(out.chunks(2).all(|p| p[0] == p[1] && (p[0] - 8192).abs() <= 1));

        // 7.1: FL FR FC LFE BL BR SL SR. Centre goes to both sides, back and side ones to
        // theirs, the LFE nowhere.
        let mut c = Converter::new(Format::F32, 8, 48_000);
        let mut out = Vec::new();
        let frame = [0.1, -0.1, 0.2, 0.9, 0.1, 0.0, 0.0, -0.1];
        c.push(&f32_bytes(&[frame, frame].concat()), 2, &mut out);
        let l = out[0] as f32 / 32767.0;
        let r = out[1] as f32 / 32767.0;
        assert!((l - (0.1 + 0.1414 + 0.0707)).abs() < 1e-3, "{l}");
        assert!((r - (-0.1 + 0.1414 - 0.0707)).abs() < 1e-3, "{r}");

        // Loud surround mixes clip rather than wrap.
        let mut c = Converter::new(Format::I32, 3, 48_000);
        let mut out = Vec::new();
        let loud: Vec<u8> = [i32::MAX, i32::MAX, i32::MAX].repeat(2).iter().flat_map(|s| s.to_le_bytes()).collect();
        c.push(&loud, 2, &mut out);
        assert_eq!(out, [32767, 32767]);
    }

    #[test]
    fn silence_is_zeros() {
        let mut c = Converter::new(Format::F32, 2, 96_000);
        let mut out = Vec::new();
        c.push_silence(960, &mut out);
        assert_eq!(out.len() / CHANNELS, 480);
        assert!(out.iter().all(|&s| s == 0));
    }
}
