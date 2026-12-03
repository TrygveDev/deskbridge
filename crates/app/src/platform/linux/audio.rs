//! The other computer's sound on this one's default output, through cpal (ALSA, which on a
//! desktop goes on to PipeWire or PulseAudio), fed from the jitter buffer with a short device
//! buffer: ALSA's default here would be 100 ms.
//!
//! No sound device (a VM, a server) just means no sound.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, SampleRate, StreamConfig};
use proto::audio::{CHANNELS, SAMPLE_RATE};

use crate::viewer::state::Shared;

/// Device buffers to try, in frames at 48 kHz (cpal splits each into four periods): 20 ms,
/// then 40 ms, then whatever the device says.
const BUFFERS: [Option<u32>; 3] = [Some(960), Some(1920), None];

pub fn spawn(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || {
            let mut complained = false;
            loop {
                if !shared.audio_on.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                match play(&shared) {
                    Ok(()) => complained = false,
                    Err(e) => {
                        if !complained {
                            eprintln!("sound: {e:#}");
                            complained = true;
                        }
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        })
        .expect("spawn sound");
}

/// Plays until sound is turned off or the device goes away.
fn play(shared: &Arc<Shared>) -> Result<()> {
    let host = cpal::default_host();
    let device = host.default_output_device().context("no sound output")?;
    let (channels, format) = pick_format(&device)?;
    let failed = Arc::new(AtomicBool::new(false));
    let mut last_err = None;
    let mut opened = None;
    for buffer in BUFFERS {
        let config = StreamConfig {
            channels,
            sample_rate: SampleRate(SAMPLE_RATE),
            buffer_size: buffer.map(BufferSize::Fixed).unwrap_or(BufferSize::Default),
        };
        match open(&device, &config, format, shared, &failed) {
            Ok(s) => {
                opened = Some((s, buffer));
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let Some((stream, buffer)) = opened else {
        return Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no stream")));
    };
    stream.play().context("start the sound")?;
    eprintln!(
        "sound: {} Hz, {channels} ch, {format:?}, buffer {}",
        SAMPLE_RATE,
        buffer.map(|b| format!("{:.0} ms", b as f32 * 1000.0 / SAMPLE_RATE as f32)).unwrap_or("default".into())
    );
    loop {
        std::thread::sleep(Duration::from_millis(200));
        if !shared.audio_on.load(Ordering::Relaxed) {
            return Ok(());
        }
        if failed.load(Ordering::Relaxed) {
            bail!("the sound output went away");
        }
    }
}

/// Two channels if the device takes them (else its smallest count), at 48 kHz, as f32 or i16.
fn pick_format(device: &cpal::Device) -> Result<(u16, SampleFormat)> {
    let rate = SampleRate(SAMPLE_RATE);
    let mut best: Option<(u16, SampleFormat)> = None;
    for c in device.supported_output_configs().context("sound formats")? {
        if c.min_sample_rate() > rate || c.max_sample_rate() < rate {
            continue;
        }
        let format = c.sample_format();
        if format != SampleFormat::F32 && format != SampleFormat::I16 {
            continue;
        }
        let score = |(ch, f): (u16, SampleFormat)| (ch == CHANNELS as u16, std::cmp::Reverse(ch), f == SampleFormat::F32);
        let this = (c.channels(), format);
        if best.is_none_or(|b| score(this) > score(b)) {
            best = Some(this);
        }
    }
    best.context("the sound output takes no 48 kHz f32 or i16 format")
}

fn open(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    shared: &Arc<Shared>,
    failed: &Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    let channels = config.channels as usize;
    let on_error = {
        let failed = failed.clone();
        move |e: cpal::StreamError| {
            eprintln!("sound: {e}");
            if matches!(e, cpal::StreamError::DeviceNotAvailable) {
                failed.store(true, Ordering::Relaxed);
            }
        }
    };
    let stream = match format {
        SampleFormat::F32 => {
            let mut fill = filler(shared.clone());
            device.build_output_stream(
                config,
                move |out: &mut [f32], _| fill(out, channels, |s| s as f32 / 32768.0),
                on_error,
                None,
            )
        }
        _ => {
            let mut fill = filler(shared.clone());
            device.build_output_stream(config, move |out: &mut [i16], _| fill(out, channels, |s| s), on_error, None)
        }
    };
    stream.context("open the sound output")
}

/// Fills a device buffer from the jitter buffer: left and right on the first two channels
/// (their mix on a mono device), silence on the rest.
fn filler<T: Copy + Default>(shared: Arc<Shared>) -> impl FnMut(&mut [T], usize, fn(i16) -> T) {
    let mut pcm: Vec<i16> = Vec::new();
    move |out, channels, conv| {
        let frames = out.len() / channels.max(1);
        pcm.resize(frames * CHANNELS, 0);
        {
            let mut jitter = shared.jitter.lock().unwrap();
            jitter.pull(&mut pcm);
            let c = &shared.counters;
            c.audio_level_us.store((jitter.level_ms() * 1000.0) as u64, Ordering::Relaxed);
            c.audio_underruns.store(jitter.underruns, Ordering::Relaxed);
        }
        for (o, s) in out.chunks_exact_mut(channels.max(1)).zip(pcm.chunks_exact(CHANNELS)) {
            if o.len() == 1 {
                o[0] = conv(((s[0] as i32 + s[1] as i32) / 2) as i16);
                continue;
            }
            for (c, v) in o.iter_mut().enumerate() {
                *v = if c < CHANNELS { conv(s[c]) } else { T::default() };
            }
        }
    }
}
