//! The sound: the other computer's audio (48 kHz stereo, through the jitter buffer) on this
//! Mac's default output, through Core Audio (cpal) with a small buffer. The output runs at the
//! rate it already has (changing a device's rate would change it for every app), so the sound
//! is resampled when that isn't 48 kHz.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use proto::audio::{CHANNELS, SAMPLE_RATE};

use crate::viewer::state::Shared;

/// Frames per Core Audio buffer: about 5 ms.
const BUFFER_FRAMES: u32 = 256;

pub fn spawn(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || {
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

/// Plays until the sound is turned off, the default output changes, or the stream fails.
fn play(shared: &Arc<Shared>) -> Result<()> {
    let host = cpal::default_host();
    let device = host.default_output_device().context("no sound output")?;
    let name = device.name().unwrap_or_default();
    let supported = device.default_output_config().context("the sound output's format")?;
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate().0;
    let frames = match supported.buffer_size() {
        SupportedBufferSize::Range { min, max } => BUFFER_FRAMES.clamp(*min, *max),
        SupportedBufferSize::Unknown => BUFFER_FRAMES,
    };
    let failed = Arc::new(AtomicBool::new(false));
    let mut config = StreamConfig { channels: channels as u16, sample_rate: cpal::SampleRate(rate), buffer_size: BufferSize::Fixed(frames) };
    let stream = match build(&device, &config, supported.sample_format(), shared, &failed) {
        Ok(s) => s,
        Err(_) => {
            config.buffer_size = BufferSize::Default;
            build(&device, &config, supported.sample_format(), shared, &failed)?
        }
    };
    stream.play().context("start the sound")?;
    eprintln!("sound: {name}, {rate} Hz, {channels} ch, {:?}", config.buffer_size);
    let mut checked = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if !shared.audio_on.load(Ordering::Relaxed) {
            return Ok(());
        }
        if failed.load(Ordering::Relaxed) {
            bail!("the sound output stopped");
        }
        if checked.elapsed() >= Duration::from_secs(1) {
            checked = Instant::now();
            let now = host.default_output_device().and_then(|d| d.name().ok());
            if now.as_deref() != Some(name.as_str()) {
                return Ok(()); // the default output changed: reopen on the new one
            }
        }
    }
}

fn build(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    shared: &Arc<Shared>,
    failed: &Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    match format {
        SampleFormat::F32 => build_as::<f32>(device, config, shared, failed, |v| v),
        SampleFormat::I16 => build_as::<i16>(device, config, shared, failed, |v| (v * 32767.0).round() as i16),
        SampleFormat::I32 => build_as::<i32>(device, config, shared, failed, |v| (v as f64 * 2147483647.0).round() as i32),
        f => bail!("the sound output wants {f:?} samples"),
    }
}

fn build_as<T: SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: &StreamConfig,
    shared: &Arc<Shared>,
    failed: &Arc<AtomicBool>,
    convert: fn(f32) -> T,
) -> Result<cpal::Stream> {
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(config.sample_rate.0);
    let shared = shared.clone();
    let failed = failed.clone();
    let stream = device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            let frames = out.len() / channels.max(1);
            resampler.fill(&shared, frames, |i, [l, r]| {
                let frame = &mut out[i * channels..(i + 1) * channels];
                match frame {
                    [m] => *m = convert((l + r) * 0.5),
                    [a, b, rest @ ..] => {
                        *a = convert(l);
                        *b = convert(r);
                        rest.iter_mut().for_each(|s| *s = convert(0.0));
                    }
                    [] => {}
                }
            });
        },
        move |e| {
            eprintln!("sound: {e}");
            failed.store(true, Ordering::Relaxed);
        },
        None,
    )?;
    Ok(stream)
}

/// 48 kHz stereo from the jitter buffer to the output's rate (linear interpolation; at 48 kHz
/// the samples pass through as they are).
struct Resampler {
    /// Source frames per output frame.
    step: f64,
    /// Where between `prev` and `next` the next output frame falls.
    pos: f64,
    prev: [f32; 2],
    next: [f32; 2],
    pending: VecDeque<[f32; 2]>,
    pull: Vec<i16>,
}

impl Resampler {
    fn new(rate: u32) -> Resampler {
        Resampler {
            step: SAMPLE_RATE as f64 / rate.max(1) as f64,
            pos: 1.0,
            prev: [0.0; 2],
            next: [0.0; 2],
            pending: VecDeque::new(),
            pull: Vec::new(),
        }
    }

    /// Makes `frames` output frames, handing each to `put` (index, left and right in -1..1).
    fn fill(&mut self, shared: &Shared, frames: usize, mut put: impl FnMut(usize, [f32; 2])) {
        // What these frames will use from the jitter buffer, taken in one go.
        let need = (self.pos + frames as f64 * self.step).floor() as usize;
        if need > self.pending.len() {
            let more = need - self.pending.len();
            self.pull.resize(more * CHANNELS, 0);
            {
                let mut jitter = shared.jitter.lock().unwrap();
                jitter.pull(&mut self.pull);
                let c = &shared.counters;
                c.audio_level_us.store((jitter.level_ms() * 1000.0) as u64, Ordering::Relaxed);
                c.audio_underruns.store(jitter.underruns, Ordering::Relaxed);
            }
            let scale = 1.0 / 32768.0;
            self.pending.extend(self.pull.chunks_exact(CHANNELS).map(|f| [f[0] as f32 * scale, f[1] as f32 * scale]));
        }
        for i in 0..frames {
            while self.pos >= 1.0 {
                self.prev = self.next;
                self.next = self.pending.pop_front().unwrap_or([0.0; 2]);
                self.pos -= 1.0;
            }
            let t = self.pos as f32;
            put(i, [self.prev[0] + (self.next[0] - self.prev[0]) * t, self.prev[1] + (self.next[1] - self.prev[1]) * t]);
            self.pos += self.step;
        }
    }
}
