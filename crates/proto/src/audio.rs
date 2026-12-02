//! Sound, Mac → PC, as plain 16-bit PCM: 48 kHz stereo is 1.5 Mbps, nothing next to the
//! video, and there's no codec delay. It travels in 2.5 ms chunks; each datagram carries its
//! chunk and the one before, so a single lost datagram loses nothing.
//!
//! On the PC, `Jitter` holds just enough to ride out the gaps between arrivals, and keeps
//! trimming itself back to that.

use std::collections::VecDeque;

use crate::wire::{KIND_AUDIO, MAX_DATAGRAM};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Frames (one sample per channel) per chunk: 2.5 ms.
pub const CHUNK_FRAMES: usize = 120;
const CHUNK_SAMPLES: usize = CHUNK_FRAMES * CHANNELS;
pub const AUDIO_HEADER: usize = 16;
const FLAG_PREVIOUS: u8 = 1;
const _: () = assert!(AUDIO_HEADER + 2 * CHUNK_SAMPLES * 2 <= MAX_DATAGRAM);

fn frames_us(frames: usize) -> u64 {
    frames as u64 * 1_000_000 / SAMPLE_RATE as u64
}

/// Host side: cuts interleaved stereo into chunks and datagrams.
pub struct AudioPacketizer {
    pending: Vec<i16>,
    /// Capture time of `pending[0]`.
    pending_us: u64,
    previous: Option<Vec<i16>>,
    seq: u32,
    out: Vec<u8>,
}

impl Default for AudioPacketizer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPacketizer {
    pub fn new() -> AudioPacketizer {
        AudioPacketizer { pending: Vec::new(), pending_us: 0, previous: None, seq: 0, out: Vec::with_capacity(MAX_DATAGRAM) }
    }

    /// Takes interleaved stereo captured at `capture_us` (its first frame), and sends every
    /// whole chunk.
    pub fn push(&mut self, samples: &[i16], capture_us: u64, mut send: impl FnMut(&[u8])) {
        if self.pending.is_empty() {
            self.pending_us = capture_us;
        }
        self.pending.extend_from_slice(samples);
        let mut at = 0;
        while self.pending.len() - at >= CHUNK_SAMPLES {
            let chunk = &self.pending[at..at + CHUNK_SAMPLES];
            let us = self.pending_us + frames_us(at / CHANNELS);
            self.out.clear();
            self.out.extend_from_slice(&[KIND_AUDIO, 0, CHANNELS as u8, 0]);
            self.out.extend_from_slice(&self.seq.to_le_bytes());
            self.out.extend_from_slice(&us.to_le_bytes());
            for s in chunk {
                self.out.extend_from_slice(&s.to_le_bytes());
            }
            if let Some(prev) = &self.previous {
                self.out[1] |= FLAG_PREVIOUS;
                for s in prev {
                    self.out.extend_from_slice(&s.to_le_bytes());
                }
            }
            send(&self.out);
            let prev = self.previous.get_or_insert_with(Vec::new);
            prev.clear();
            prev.extend_from_slice(chunk);
            self.seq = self.seq.wrapping_add(1);
            at += CHUNK_SAMPLES;
        }
        self.pending.drain(..at);
        self.pending_us += frames_us(at / CHANNELS);
    }

    /// Forget the chunk carried along (the stream stopped: the next one starts afresh).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.previous = None;
    }
}

/// Client side: puts chunks back in order, filling a single gap from the next datagram.
#[derive(Default)]
pub struct AudioReceiver {
    next: Option<u32>,
    pub chunks: u64,
    /// Chunks that never came (two or more datagrams lost in a row).
    pub lost: u64,
}

impl AudioReceiver {
    /// Hands `out` the chunks this datagram completes, in order (each interleaved stereo).
    pub fn push(&mut self, d: &[u8], mut out: impl FnMut(&[i16])) {
        if d.len() < AUDIO_HEADER + CHUNK_SAMPLES * 2 || d[0] != KIND_AUDIO || d[2] as usize != CHANNELS {
            return;
        }
        let seq = u32::from_le_bytes(d[4..8].try_into().unwrap());
        let samples = |from: usize| -> Vec<i16> {
            d[from..from + CHUNK_SAMPLES * 2].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
        };
        let has_prev = d[1] & FLAG_PREVIOUS != 0 && d.len() >= AUDIO_HEADER + 2 * CHUNK_SAMPLES * 2;
        let ahead = self.next.map(|n| seq.wrapping_sub(n) as i32);
        match ahead {
            // Late or repeated.
            Some(a) if a < 0 && a > -1000 => return,
            // Missed one or more: the one just before rides along in this datagram.
            Some(a) if a > 0 && a < 1000 => {
                if has_prev {
                    self.lost += a as u64 - 1;
                    out(&samples(AUDIO_HEADER + CHUNK_SAMPLES * 2));
                    self.chunks += 1;
                } else {
                    self.lost += a as u64;
                }
            }
            _ => {} // first, or the host started over
        }
        out(&samples(AUDIO_HEADER));
        self.chunks += 1;
        self.next = Some(seq.wrapping_add(1));
    }
}

/// The PC's sound queue between the network and the sound card.
///
/// It starts playing once `target` frames are in. After that it watches the lowest the queue
/// got each second: more than a couple of ms left over is delay nobody needs, so it drops it;
/// running near empty (the two clocks drift apart) it repeats a little. An underrun means
/// arrivals are burstier than thought, so it waits for more before playing again.
pub struct Jitter {
    buf: VecDeque<i16>,
    playing: bool,
    target: usize,
    low: usize,
    pulled: usize,
    pub underruns: u64,
}

const MS: usize = SAMPLE_RATE as usize / 1000;
/// What the queue should still hold at its lowest.
const SLACK: usize = 2 * MS;
const START_TARGET: usize = 15 * MS;
const MAX_TARGET: usize = 80 * MS;
const MAX_QUEUE: usize = 250 * MS;

impl Default for Jitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Jitter {
    pub fn new() -> Jitter {
        Jitter { buf: VecDeque::new(), playing: false, target: START_TARGET, low: usize::MAX, pulled: 0, underruns: 0 }
    }

    /// Frames queued.
    pub fn frames(&self) -> usize {
        self.buf.len() / CHANNELS
    }

    pub fn level_ms(&self) -> f32 {
        self.frames() as f32 / MS as f32
    }

    pub fn push(&mut self, samples: &[i16]) {
        self.buf.extend(samples);
        if self.frames() > MAX_QUEUE {
            let drop = (self.frames() - self.target) * CHANNELS;
            self.buf.drain(..drop);
        }
    }

    /// Fills `out` (interleaved stereo) with what's due, or silence.
    pub fn pull(&mut self, out: &mut [i16]) {
        let want = out.len() / CHANNELS;
        if !self.playing {
            if self.frames() < self.target {
                out.fill(0);
                return;
            }
            self.playing = true;
            self.low = usize::MAX;
            self.pulled = 0;
        }
        if self.frames() < want {
            // Ran dry: play what's left, then wait for a bigger cushion.
            let have = self.buf.len();
            for (o, s) in out.iter_mut().zip(self.buf.drain(..)) {
                *o = s;
            }
            out[have..].fill(0);
            self.playing = false;
            self.underruns += 1;
            self.target = (self.target + 5 * MS).min(MAX_TARGET);
            return;
        }
        for (o, s) in out.iter_mut().zip(self.buf.drain(..want * CHANNELS)) {
            *o = s;
        }
        self.low = self.low.min(self.frames());
        self.pulled += want;
        if self.pulled >= SAMPLE_RATE as usize {
            if self.low > SLACK + MS {
                let drop = (self.low - SLACK) * CHANNELS;
                self.buf.drain(..drop);
            } else if self.low < MS / 2 {
                // Repeat the next millisecond: the sender's clock is a touch slow.
                let again: Vec<i16> = self.buf.iter().take(MS * CHANNELS).copied().collect();
                for s in again.into_iter().rev() {
                    self.buf.push_front(s);
                }
            }
            self.low = usize::MAX;
            self.pulled = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize, from: i16) -> Vec<i16> {
        (0..n as i16).map(|i| from.wrapping_add(i)).collect()
    }

    #[test]
    fn chunks_survive_a_single_loss_and_count_a_double() {
        let mut p = AudioPacketizer::new();
        let mut sent = Vec::new();
        let input = ramp(CHUNK_SAMPLES * 6 + 10, 0);
        p.push(&input, 1000, |d| sent.push(d.to_vec()));
        assert_eq!(sent.len(), 6);
        assert!(sent.iter().all(|d| d.len() <= MAX_DATAGRAM));

        let mut r = AudioReceiver::default();
        let mut got = Vec::new();
        for (i, d) in sent.iter().enumerate() {
            if i == 2 || i == 4 {
                continue; // single losses: the next datagram brings them
            }
            r.push(d, |s| got.extend_from_slice(s));
        }
        assert_eq!(got, &input[..CHUNK_SAMPLES * 6]);
        assert_eq!(r.lost, 0);

        // Two in a row: one chunk is gone for good.
        let mut r = AudioReceiver::default();
        let mut n = 0;
        for (i, d) in sent.iter().enumerate() {
            if i == 2 || i == 3 {
                continue;
            }
            r.push(d, |_| n += 1);
        }
        assert_eq!(n, 5);
        assert_eq!(r.lost, 1);

        // The leftover 10 samples go out with the next push.
        let mut more = Vec::new();
        p.push(&ramp(CHUNK_SAMPLES - 10, 0), 0, |d| more.push(d.to_vec()));
        assert_eq!(more.len(), 1);
    }

    #[test]
    fn jitter_buffers_then_trims_itself_down() {
        let mut j = Jitter::new();
        let mut out = vec![0i16; 480 * CHANNELS]; // 10 ms pulls
        j.push(&vec![1; 5 * MS * CHANNELS]);
        j.pull(&mut out);
        assert!(out.iter().all(|&s| s == 0), "not enough yet: silence");
        // A steady stream with a 40 ms cushion: after a second it trims to a few ms.
        j.push(&vec![1; 35 * MS * CHANNELS]);
        for _ in 0..200 {
            j.push(&vec![1; 480 * CHANNELS]);
            j.pull(&mut out);
            assert!(out.iter().all(|&s| s == 1));
        }
        assert!(j.level_ms() < 5.0, "still {} ms queued", j.level_ms());
        assert_eq!(j.underruns, 0);
        // A dry spell is an underrun, and the next start waits longer.
        for _ in 0..3 {
            j.pull(&mut out);
        }
        assert_eq!(j.underruns, 1);
    }
}
