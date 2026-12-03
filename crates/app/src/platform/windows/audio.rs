//! The Mac's sound on this PC's default output (your headset), through WASAPI in shared mode
//! with the shortest period the device allows, fed from the jitter buffer.
//!
//! It follows the default device: plug in another headset, or pick another output in Windows,
//! and the sound moves within a second.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use proto::audio::{CHANNELS, SAMPLE_RATE};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use crate::viewer::state::Shared;

pub fn spawn(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || {
            super::winutil::raise_thread_priority("Pro Audio");
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            loop {
                if !shared.audio_on.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                if let Err(e) = play(&shared) {
                    eprintln!("sound: {e:#}");
                    std::thread::sleep(Duration::from_millis(1000));
                }
            }
        })
        .expect("spawn sound");
}

#[derive(Clone, Copy)]
enum Sample {
    F32,
    I16,
}

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Mix(*mut WAVEFORMATEX);
impl Drop for Mix {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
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

/// Plays until the default device changes, sound is turned off, or something fails.
fn play(shared: &Shared) -> Result<()> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("audio devices")?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).context("no sound output")?;
        let id = device_id(&device);

        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("audio client")?;
        let mix = Mix(client.GetMixFormat().context("mix format")?);
        let m = &*mix.0;
        let float = m.wFormatTag == WAVE_FORMAT_IEEE_FLOAT as u16
            || (m.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16
                && std::ptr::addr_of!((*(mix.0 as *const WAVEFORMATEXTENSIBLE)).SubFormat).read_unaligned()
                    == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
        let native = m.nSamplesPerSec == SAMPLE_RATE && (float || m.wBitsPerSample == 16);

        // The device's own format at 48 kHz: the shortest period IAudioClient3 allows. Else ours,
        // converted by Windows.
        let event = Event(CreateEventW(None, false, false, None)?);
        let ours = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * CHANNELS as u32 * 2,
            nBlockAlign: CHANNELS as u16 * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let (client, format, channels, period) = if native {
            let channels = m.nChannels as usize;
            let kind = if float { Sample::F32 } else { Sample::I16 };
            match low_latency(&device, mix.0) {
                Ok((c, period)) => (c, kind, channels, period),
                Err(_) => {
                    let c: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                    c.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, mix.0, None)
                        .context("open the sound output")?;
                    let period = default_period(&c);
                    (c, kind, channels, period)
                }
            }
        } else {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    0,
                    0,
                    &ours,
                    None,
                )
                .context("open the sound output")?;
            let period = default_period(&client);
            (client, Sample::I16, CHANNELS, period)
        };
        client.SetEventHandle(event.0)?;
        let render: IAudioRenderClient = client.GetService()?;
        let buffer_frames = client.GetBufferSize()? as usize;
        // Keep about two periods queued in the device: enough not to starve, no more.
        let queue = (period * 2).clamp(64, buffer_frames);
        eprintln!(
            "sound: {} Hz, {} ch, period {:.1} ms",
            SAMPLE_RATE,
            channels,
            period as f32 * 1000.0 / SAMPLE_RATE as f32
        );
        client.Start()?;
        let result = (|| -> Result<()> {
            let mut pcm = vec![0i16; buffer_frames * CHANNELS];
            let mut checked = Instant::now();
            loop {
                if WaitForSingleObject(event.0, 200) != WAIT_OBJECT_0 && !shared.audio_on.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if checked.elapsed() > Duration::from_secs(1) {
                    checked = Instant::now();
                    if !shared.audio_on.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let now = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok();
                    if now.map(|d| device_id(&d)).as_deref() != Some(id.as_str()) {
                        return Ok(()); // the default output changed: reopen on the new one
                    }
                }
                let padding = client.GetCurrentPadding()? as usize;
                let frames = queue.saturating_sub(padding).min(buffer_frames - padding);
                if frames == 0 {
                    continue;
                }
                let pcm = &mut pcm[..frames * CHANNELS];
                {
                    let mut jitter = shared.jitter.lock().unwrap();
                    jitter.pull(pcm);
                    shared.counters.audio_level_us.store((jitter.level_ms() * 1000.0) as u64, Ordering::Relaxed);
                    shared.counters.audio_underruns.store(jitter.underruns, Ordering::Relaxed);
                }
                let data = render.GetBuffer(frames as u32)?;
                write(data, pcm, frames, channels, format);
                render.ReleaseBuffer(frames as u32, 0)?;
            }
        })();
        let _ = client.Stop();
        result
    }
}

/// The device's mix format with its smallest shared-mode period (often 2.67 ms, not 10).
unsafe fn low_latency(device: &IMMDevice, format: *const WAVEFORMATEX) -> Result<(IAudioClient, usize)> {
    unsafe {
        let c3: IAudioClient3 = device.Activate(CLSCTX_ALL, None)?;
        let (mut default, mut fundamental, mut min, mut max) = (0, 0, 0, 0);
        c3.GetSharedModeEnginePeriod(format, &mut default, &mut fundamental, &mut min, &mut max)?;
        if min == 0 {
            bail!("no period");
        }
        c3.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, min, format, None)?;
        Ok((c3.cast()?, min as usize))
    }
}

fn default_period(client: &IAudioClient) -> usize {
    let mut default = 0i64;
    unsafe {
        let _ = client.GetDevicePeriod(Some(&mut default), None);
    }
    // 100 ns units to frames; 10 ms if it won't say.
    if default > 0 { (default as u64 * SAMPLE_RATE as u64 / 10_000_000) as usize } else { 480 }
}

/// Stereo i16 into the device's format: its sample type, its channel count (left and right on
/// the first two, silence on the rest).
unsafe fn write(data: *mut u8, pcm: &[i16], frames: usize, channels: usize, format: Sample) {
    unsafe {
        match format {
            Sample::F32 => {
                let out = std::slice::from_raw_parts_mut(data as *mut f32, frames * channels);
                for (f, o) in out.chunks_exact_mut(channels).enumerate() {
                    for (c, v) in o.iter_mut().enumerate() {
                        *v = if c < CHANNELS { pcm[f * CHANNELS + c] as f32 / 32768.0 } else { 0.0 };
                    }
                }
            }
            Sample::I16 => {
                let out = std::slice::from_raw_parts_mut(data as *mut i16, frames * channels);
                for (f, o) in out.chunks_exact_mut(channels).enumerate() {
                    for (c, v) in o.iter_mut().enumerate() {
                        *v = if c < CHANNELS { pcm[f * CHANNELS + c] } else { 0 };
                    }
                }
            }
        }
    }
}
