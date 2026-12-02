//! Encoded frames to shards and back, with Reed–Solomon parity so a lost datagram or two over
//! Wi-Fi doesn't lose the frame. Nothing is ever retransmitted: a frame that can't be rebuilt is
//! dropped, and the client asks for a keyframe instead (see `client`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use crate::wire::{Codec, FLAG_KEYFRAME, MAX_DATAGRAM, SHARD_BYTES, ShardHeader, VIDEO_HEADER};

/// Reed–Solomon (this implementation) handles at most this many data shards: 38 MB frames.
const MAX_DATA_SHARDS: usize = 32_768;

/// How many parity shards a frame of `data` shards gets at `percent` overhead: at least one,
/// so even the smallest frame survives a single lost datagram.
pub fn parity_for(data: usize, percent: u8) -> usize {
    if percent == 0 { 0 } else { (data * percent as usize).div_ceil(100).max(1) }
}

/// Splits frames into datagrams.
pub struct Packetizer {
    pub codec: Codec,
    pub generation: u8,
    pub fec_percent: u8,
    next_frame: u32,
    encoder: Option<ReedSolomonEncoder>,
    datagram: Vec<u8>,
    padded: Vec<u8>,
}

impl Packetizer {
    pub fn new(codec: Codec, generation: u8, fec_percent: u8) -> Packetizer {
        Packetizer {
            codec,
            generation,
            fec_percent,
            next_frame: 0,
            encoder: None,
            datagram: vec![0; MAX_DATAGRAM],
            padded: vec![0; SHARD_BYTES],
        }
    }

    /// Sends `frame` as datagrams through `send` (data shards first, then parity) and returns
    /// its frame id. The last data shard goes out short; the receiver pads it.
    pub fn packetize(&mut self, frame: &[u8], keyframe: bool, capture_us: u64, mut send: impl FnMut(&[u8])) -> u32 {
        let id = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        let data = frame.len().div_ceil(SHARD_BYTES).clamp(1, MAX_DATA_SHARDS);
        let frame = &frame[..frame.len().min(data * SHARD_BYTES)];
        let parity = parity_for(data, self.fec_percent).min(u16::MAX as usize - data);
        let mut header = ShardHeader {
            flags: if keyframe { FLAG_KEYFRAME } else { 0 },
            codec: self.codec,
            generation: self.generation,
            frame_id: id,
            index: 0,
            data_shards: data as u16,
            parity_shards: parity as u16,
            frame_len: frame.len() as u32,
            capture_us,
        };

        let mut encoder = if parity > 0 { self.encoder(data, parity) } else { None };
        for (i, chunk) in frame.chunks(SHARD_BYTES).chain(frame.is_empty().then_some(&[][..])).enumerate() {
            header.index = i as u16;
            header.write(&mut self.datagram);
            self.datagram[VIDEO_HEADER..VIDEO_HEADER + chunk.len()].copy_from_slice(chunk);
            send(&self.datagram[..VIDEO_HEADER + chunk.len()]);
            if let Some(enc) = encoder.as_mut() {
                self.padded[..chunk.len()].copy_from_slice(chunk);
                self.padded[chunk.len()..].fill(0);
                // Can't fail: the counts and sizes match what the encoder was set up with.
                let _ = enc.add_original_shard(&self.padded);
            }
        }
        if let Some(mut enc) = encoder.take() {
            if let Ok(result) = enc.encode() {
                for (i, shard) in result.recovery_iter().enumerate() {
                    header.index = (data + i) as u16;
                    header.write(&mut self.datagram);
                    self.datagram[VIDEO_HEADER..].copy_from_slice(shard);
                    send(&self.datagram);
                }
            }
            self.encoder = Some(enc);
        }
        id
    }

    fn encoder(&mut self, data: usize, parity: usize) -> Option<ReedSolomonEncoder> {
        match self.encoder.take() {
            Some(mut e) => e.reset(data, parity, SHARD_BYTES).ok().map(|_| e),
            None => ReedSolomonEncoder::new(data, parity, SHARD_BYTES).ok(),
        }
    }
}

/// A frame put back together.
#[derive(Debug)]
pub struct Frame {
    pub id: u32,
    pub keyframe: bool,
    pub codec: Codec,
    pub capture_us: u64,
    pub data: Vec<u8>,
    /// Frames between the previous one delivered and this one that never arrived. Anything
    /// but 0 means this frame's references may be missing (unless it's a keyframe).
    pub skipped: u32,
    /// Parity was needed to rebuild it.
    pub recovered: bool,
    /// When its first shard arrived and when it was complete.
    pub first_at: Instant,
    pub done_at: Instant,
}

struct Partial {
    keyframe: bool,
    codec: Codec,
    capture_us: u64,
    frame_len: usize,
    data: usize,
    parity: usize,
    shards: Vec<Option<Vec<u8>>>,
    have_data: usize,
    have: usize,
    first_at: Instant,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReassemblyStats {
    pub shards: u64,
    pub frames: u64,
    pub recovered: u64,
    /// Frames given up on (not rebuildable in time, or overtaken by a newer frame).
    pub lost: u64,
}

pub struct Reassembler {
    partial: BTreeMap<u32, Partial>,
    last_done: Option<u32>,
    generation: Option<u8>,
    pub stats: ReassemblyStats,
}

impl Default for Reassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl Reassembler {
    pub fn new() -> Reassembler {
        Reassembler { partial: BTreeMap::new(), last_done: None, generation: None, stats: ReassemblyStats::default() }
    }

    pub fn reset(&mut self) {
        self.partial.clear();
        self.last_done = None;
        self.generation = None;
    }

    /// Takes one video datagram; returns a frame once it's complete (or rebuilt from parity).
    pub fn push(&mut self, datagram: &[u8], now: Instant) -> Option<Frame> {
        let h = ShardHeader::read(datagram)?;
        let payload = &datagram[VIDEO_HEADER..];
        if self.generation != Some(h.generation) {
            // A new stream: its frame ids start again from 0.
            self.reset();
            self.generation = Some(h.generation);
        }
        if self.last_done.is_some_and(|last| h.frame_id <= last) {
            return None; // late: a newer frame is already out
        }
        self.stats.shards += 1;

        let data = h.data_shards as usize;
        let parity = h.parity_shards as usize;
        let p = self.partial.entry(h.frame_id).or_insert_with(|| Partial {
            keyframe: h.keyframe(),
            codec: h.codec,
            capture_us: h.capture_us,
            frame_len: h.frame_len as usize,
            data,
            parity,
            shards: vec![None; data + parity],
            have_data: 0,
            have: 0,
            first_at: now,
        });
        if p.data != data || p.parity != parity || p.frame_len != h.frame_len as usize {
            return None; // disagrees with the frame's other shards
        }
        let index = h.index as usize;
        if p.shards[index].is_some() {
            return None;
        }
        let shard = if index < data {
            // Data shards are padded to full size, as the parity was computed over.
            let expected = (p.frame_len - (index * SHARD_BYTES).min(p.frame_len)).min(SHARD_BYTES);
            if payload.len() != expected {
                return None;
            }
            let mut s = vec![0u8; SHARD_BYTES];
            s[..payload.len()].copy_from_slice(payload);
            p.have_data += 1;
            s
        } else {
            if payload.len() != SHARD_BYTES {
                return None;
            }
            payload.to_vec()
        };
        p.shards[index] = Some(shard);
        p.have += 1;

        let recovered = if p.have_data == data {
            false
        } else if parity > 0 && p.have >= data {
            if !rebuild(p) {
                return None;
            }
            true
        } else {
            return None;
        };
        let p = self.partial.remove(&h.frame_id)?;
        Some(self.finish(h.frame_id, p, recovered, now))
    }

    fn finish(&mut self, id: u32, p: Partial, recovered: bool, now: Instant) -> Frame {
        let skipped = match self.last_done {
            Some(last) => id - last - 1,
            None => 0,
        };
        // Everything older is now useless.
        let older: Vec<u32> = self.partial.range(..id).map(|(k, _)| *k).collect();
        for k in &older {
            self.partial.remove(k);
        }
        self.stats.lost += skipped as u64;
        self.stats.frames += 1;
        self.stats.recovered += recovered as u64;
        self.last_done = Some(id);

        let mut data = Vec::with_capacity(p.frame_len);
        for s in p.shards.into_iter().take(p.data) {
            let s = s.unwrap_or_default();
            let n = (p.frame_len - data.len()).min(SHARD_BYTES);
            data.extend_from_slice(&s[..n.min(s.len())]);
        }
        Frame {
            id,
            keyframe: p.keyframe,
            codec: p.codec,
            capture_us: p.capture_us,
            data,
            skipped,
            recovered,
            first_at: p.first_at,
            done_at: now,
        }
    }

    /// Gives up on frames still incomplete after `max_age`; returns how many. Needed when the
    /// stream goes quiet (the Mac only sends frames when the screen changes), so a lost last
    /// frame is noticed without waiting for a next one.
    pub fn expire(&mut self, now: Instant, max_age: Duration) -> u32 {
        let stale: Vec<u32> =
            self.partial.iter().filter(|(_, p)| now.duration_since(p.first_at) > max_age).map(|(k, _)| *k).collect();
        for k in &stale {
            self.partial.remove(k);
        }
        stale.len() as u32
    }
}

/// Fills in a partial frame's missing data shards from its parity. False if it can't.
fn rebuild(p: &mut Partial) -> bool {
    let Ok(mut dec) = ReedSolomonDecoder::new(p.data, p.parity, SHARD_BYTES) else { return false };
    for (i, s) in p.shards.iter().enumerate() {
        if let Some(s) = s {
            let added = if i < p.data { dec.add_original_shard(i, s) } else { dec.add_recovery_shard(i - p.data, s) };
            if added.is_err() {
                return false;
            }
        }
    }
    let Ok(result) = dec.decode() else { return false };
    let restored: Vec<(usize, Vec<u8>)> = result.restored_original_iter().map(|(i, s)| (i, s.to_vec())).collect();
    for (i, s) in restored {
        p.shards[i] = Some(s);
    }
    p.shards[..p.data].iter().all(Option::is_some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_bytes(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    fn shards_of(p: &mut Packetizer, frame: &[u8], key: bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        p.packetize(frame, key, 1234, |d| out.push(d.to_vec()));
        out
    }

    #[test]
    fn every_datagram_fits_the_mtu() {
        let mut p = Packetizer::new(Codec::Hevc, 0, 20);
        for len in [0, 1, SHARD_BYTES - 1, SHARD_BYTES, SHARD_BYTES + 1, 500_000] {
            for d in shards_of(&mut p, &frame_bytes(len, 1), false) {
                assert!(d.len() <= MAX_DATAGRAM);
            }
        }
    }

    #[test]
    fn frames_survive_intact_without_loss() {
        let mut p = Packetizer::new(Codec::Hevc, 0, 10);
        let mut r = Reassembler::new();
        let now = Instant::now();
        for (n, len) in [0usize, 7, SHARD_BYTES, SHARD_BYTES * 3 + 5, 200_000].into_iter().enumerate() {
            let f = frame_bytes(len, n as u8);
            let mut got = None;
            for d in shards_of(&mut p, &f, n == 0) {
                if let Some(frame) = r.push(&d, now) {
                    assert!(got.is_none(), "frame delivered twice");
                    got = Some(frame);
                }
            }
            let got = got.expect("frame delivered");
            assert_eq!(got.data, f);
            assert_eq!(got.keyframe, n == 0);
            assert_eq!(got.skipped, 0);
            assert!(!got.recovered);
        }
    }

    #[test]
    fn lost_shards_are_rebuilt_from_parity() {
        let mut p = Packetizer::new(Codec::Hevc, 0, 25);
        let mut r = Reassembler::new();
        let f = frame_bytes(SHARD_BYTES * 8 + 100, 9); // 9 data shards, 3 parity
        let shards = shards_of(&mut p, &f, true);
        assert_eq!(shards.len(), 12);
        let mut got = None;
        // Lose three data shards, including the short last one.
        for (i, d) in shards.iter().enumerate() {
            if [0, 4, 8].contains(&i) {
                continue;
            }
            if let Some(frame) = r.push(d, Instant::now()) {
                got = Some(frame);
            }
        }
        let got = got.expect("rebuilt");
        assert!(got.recovered);
        assert_eq!(got.data, f);
    }

    #[test]
    fn too_much_loss_skips_the_frame_and_says_so() {
        let mut p = Packetizer::new(Codec::Hevc, 0, 10);
        let mut r = Reassembler::new();
        let now = Instant::now();
        let a = shards_of(&mut p, &frame_bytes(SHARD_BYTES * 4, 1), true);
        let b = shards_of(&mut p, &frame_bytes(SHARD_BYTES * 4, 2), false); // lost
        let c = shards_of(&mut p, &frame_bytes(100, 3), false);
        assert!(a.iter().filter_map(|d| r.push(d, now)).count() == 1);
        assert!(b.iter().skip(2).filter_map(|d| r.push(d, now)).count() == 0);
        let got: Vec<Frame> = c.iter().filter_map(|d| r.push(d, now)).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].skipped, 1);
        // The lost frame's late shards change nothing now.
        assert!(b.iter().take(2).filter_map(|d| r.push(d, now)).count() == 0);
        assert_eq!(r.stats.lost, 1);
    }

    #[test]
    fn a_new_generation_starts_over() {
        let mut r = Reassembler::new();
        let now = Instant::now();
        let mut old = Packetizer::new(Codec::Hevc, 1, 0);
        for _ in 0..5 {
            for d in shards_of(&mut old, &frame_bytes(10, 0), false) {
                r.push(&d, now);
            }
        }
        let mut new = Packetizer::new(Codec::Hevc, 2, 0);
        let got: Vec<Frame> =
            shards_of(&mut new, &frame_bytes(10, 0), true).iter().filter_map(|d| r.push(d, now)).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, 0);
        assert_eq!(got[0].skipped, 0);
    }

    #[test]
    fn stale_partials_expire() {
        let mut p = Packetizer::new(Codec::Hevc, 0, 0);
        let mut r = Reassembler::new();
        let t0 = Instant::now();
        let s = shards_of(&mut p, &frame_bytes(SHARD_BYTES * 2, 0), true);
        assert!(r.push(&s[0], t0).is_none());
        assert_eq!(r.expire(t0 + Duration::from_millis(10), Duration::from_millis(50)), 0);
        assert_eq!(r.expire(t0 + Duration::from_millis(60), Duration::from_millis(50)), 1);
    }
}
