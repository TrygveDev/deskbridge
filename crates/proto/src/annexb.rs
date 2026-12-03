//! H.264/HEVC bitstream helpers. Frames always travel as Annex B (start-code delimited NAL
//! units), with the parameter sets in front of every keyframe, which is what Windows' decoders
//! want. VideoToolbox hands out length-prefixed ("AVCC") NAL units instead: `avcc_to_annexb`.

use crate::wire::Codec;

pub const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Appends a start code and the NAL unit.
pub fn push_nal(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&START_CODE);
    out.extend_from_slice(nal);
}

/// Converts length-prefixed NAL units (`len_size` bytes of big-endian length each) to Annex B,
/// appending to `out`. False if a length runs past the end.
pub fn avcc_to_annexb(src: &[u8], len_size: usize, out: &mut Vec<u8>) -> bool {
    if !(1..=4).contains(&len_size) {
        return false;
    }
    let mut at = 0;
    while at < src.len() {
        let Some(len_bytes) = src.get(at..at + len_size) else { return false };
        let len = len_bytes.iter().fold(0usize, |acc, b| (acc << 8) | *b as usize);
        at += len_size;
        let Some(nal) = src.get(at..at + len) else { return false };
        push_nal(out, nal);
        at += len;
    }
    true
}

/// The NAL units in an Annex B buffer, without their start codes.
pub fn nal_units(buf: &[u8]) -> Vec<&[u8]> {
    let starts = start_codes(buf, 0);
    let mut out = Vec::with_capacity(starts.len());
    for (k, &(_, payload)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map(|s| s.0).unwrap_or(buf.len());
        if payload < end {
            out.push(&buf[payload..end]);
        }
    }
    out
}

/// (start of the start code including a leading zero, start of the NAL unit) from `from` on.
fn start_codes(buf: &[u8], from: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = from;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            let sc = if i > 0 && buf[i - 1] == 0 { i - 1 } else { i };
            out.push((sc, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

fn nal_type(codec: Codec, nal: &[u8]) -> Option<u8> {
    let b = *nal.first()?;
    Some(match codec {
        Codec::H264 => b & 0x1f,
        Codec::Hevc => (b >> 1) & 0x3f,
    })
}

/// A picture coded on its own (IDR/IRAP).
fn is_key_nal(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => t == 5,
        Codec::Hevc => (16..=23).contains(&t),
    }
}

fn is_vcl(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => (1..=5).contains(&t),
        Codec::Hevc => t <= 31,
    }
}

/// A NAL unit that can only come before a picture's slices, so it opens a new access unit.
fn opens_au(codec: Codec, t: u8) -> bool {
    match codec {
        // SEI, SPS, PPS, AUD, and 14..18 (prefix NAL, subset SPS, reserved).
        Codec::H264 => matches!(t, 6..=9 | 14..=18),
        // VPS, SPS, PPS, AUD, prefix SEI, and the reserved 41..44, 48..55.
        Codec::Hevc => matches!(t, 32..=35 | 39 | 41..=44 | 48..=55),
    }
}

/// The first slice of a picture (so a new access unit, if one already has slices).
fn first_slice(codec: Codec, nal: &[u8]) -> bool {
    match codec {
        // first_mb_in_slice == 0: its ue(v) code is the single bit 1.
        Codec::H264 => nal.get(1).is_some_and(|b| b & 0x80 != 0),
        // first_slice_segment_in_pic_flag, right after the two-byte header.
        Codec::Hevc => nal.get(2).is_some_and(|b| b & 0x80 != 0),
    }
}

/// Whether an Annex B frame holds a keyframe.
pub fn is_keyframe(codec: Codec, frame: &[u8]) -> bool {
    nal_units(frame).iter().any(|n| nal_type(codec, n).is_some_and(|t| is_key_nal(codec, t)))
}

/// A parameter set: SPS or PPS (H.264); VPS, SPS or PPS (HEVC).
fn is_parameter_set(codec: Codec, t: u8) -> bool {
    match codec {
        Codec::H264 => matches!(t, 7 | 8),
        Codec::Hevc => matches!(t, 32..=34),
    }
}

/// The parameter sets in an Annex B frame, as Annex B (empty if it has none).
pub fn parameter_sets(codec: Codec, frame: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nal_units(frame) {
        if nal_type(codec, nal).is_some_and(|t| is_parameter_set(codec, t)) {
            push_nal(&mut out, nal);
        }
    }
    out
}

/// Whether an Annex B frame carries an SPS (so a decoder can start from it).
pub fn has_sps(codec: Codec, frame: &[u8]) -> bool {
    let sps = match codec {
        Codec::H264 => 7,
        Codec::Hevc => 33,
    };
    nal_units(frame).iter().any(|n| nal_type(codec, n) == Some(sps))
}

/// Whether a length-prefixed (AVCC) frame holds a keyframe.
pub fn avcc_is_keyframe(codec: Codec, src: &[u8], len_size: usize) -> bool {
    let mut at = 0;
    while at + len_size <= src.len() {
        let len = src[at..at + len_size].iter().fold(0usize, |acc, b| (acc << 8) | *b as usize);
        at += len_size;
        if let Some(t) = src.get(at..at + len).and_then(|n| nal_type(codec, n))
            && is_key_nal(codec, t)
        {
            return true;
        }
        at += len;
    }
    false
}

/// Cuts a raw Annex B byte stream (from ffmpeg, say) into access units, one per picture.
/// An access unit comes out once the next one's first NAL unit starts arriving, so the stream
/// runs one picture behind (fine for the test sender, which is all this is for).
pub struct AuSplitter {
    codec: Codec,
    buf: Vec<u8>,
    scan: usize,
    /// Start codes found, not yet classified: (start code, NAL unit).
    pending: Vec<(usize, usize)>,
    au_start: usize,
    au_has_vcl: bool,
}

impl AuSplitter {
    pub fn new(codec: Codec) -> AuSplitter {
        AuSplitter { codec, buf: Vec::new(), scan: 0, pending: Vec::new(), au_start: 0, au_has_vcl: false }
    }

    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let found = start_codes(&self.buf, self.scan);
        // Resume where a start code could still begin (it may straddle two pushes).
        self.scan = found.last().map(|s| s.1).unwrap_or(0).max(self.buf.len().saturating_sub(3)).max(self.scan);
        self.pending.extend(found);

        let mut out = Vec::new();
        // A NAL can be classified once its first three bytes (header and slice flag) are in.
        let complete = self.pending.iter().take_while(|p| p.1 + 3 <= self.buf.len()).count();
        for &(sc, nal) in &self.pending[..complete] {
            let header = &self.buf[nal..nal + 3];
            let Some(t) = nal_type(self.codec, header) else { continue };
            let vcl = is_vcl(self.codec, t);
            let opens = opens_au(self.codec, t) || (vcl && first_slice(self.codec, header));
            if opens && self.au_has_vcl {
                out.push(self.buf[self.au_start..sc].to_vec());
                self.au_start = sc;
                self.au_has_vcl = false;
            }
            if vcl {
                self.au_has_vcl = true;
            }
        }
        self.pending.drain(..complete);

        // Drop what's been handed out.
        if self.au_start > 0 {
            let cut = self.au_start;
            self.buf.drain(..cut);
            self.scan -= cut;
            self.au_start = 0;
            for p in &mut self.pending {
                p.0 -= cut;
                p.1 -= cut;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // HEVC NAL headers: type << 1, then layer/tid byte 0x01.
    fn hevc(t: u8, first_slice: bool) -> Vec<u8> {
        vec![t << 1, 0x01, if first_slice { 0x80 } else { 0x00 }, 0xAB, 0xCD]
    }

    fn annexb(nals: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for n in nals {
            push_nal(&mut out, n);
        }
        out
    }

    #[test]
    fn avcc_converts_to_annexb() {
        let src = [0, 0, 0, 2, 0xAA, 0xBB, 0, 0, 0, 1, 0xCC];
        let mut out = Vec::new();
        assert!(avcc_to_annexb(&src, 4, &mut out));
        assert_eq!(out, [0, 0, 0, 1, 0xAA, 0xBB, 0, 0, 0, 1, 0xCC]);
        assert!(!avcc_to_annexb(&[0, 0, 0, 9, 1], 4, &mut Vec::new()));
        assert_eq!(nal_units(&out), vec![&[0xAA, 0xBB][..], &[0xCC][..]]);
    }

    #[test]
    fn keyframes_are_recognised() {
        let key = annexb(&[hevc(32, false), hevc(33, false), hevc(34, false), hevc(19, true)]);
        let delta = annexb(&[hevc(1, true)]);
        assert!(is_keyframe(Codec::Hevc, &key));
        assert!(!is_keyframe(Codec::Hevc, &delta));
        assert!(avcc_is_keyframe(Codec::Hevc, &[0, 0, 0, 3, 19 << 1, 1, 0x80], 4));
        assert!(!avcc_is_keyframe(Codec::Hevc, &[0, 0, 0, 3, 1 << 1, 1, 0x80], 4));
    }

    #[test]
    fn parameter_sets_are_found() {
        let key = annexb(&[hevc(35, false), hevc(32, false), hevc(33, false), hevc(34, false), hevc(19, true)]);
        assert!(has_sps(Codec::Hevc, &key));
        assert_eq!(parameter_sets(Codec::Hevc, &key), annexb(&[hevc(32, false), hevc(33, false), hevc(34, false)]));
        let bare = annexb(&[hevc(19, true)]);
        assert!(!has_sps(Codec::Hevc, &bare));
        assert!(parameter_sets(Codec::Hevc, &bare).is_empty());
        // H.264: AUD, SPS, PPS, IDR.
        let h264 = annexb(&[vec![9, 0xF0], vec![0x67, 0x64, 0x00], vec![0x68, 0xEE], vec![0x65, 0x88]]);
        assert!(has_sps(Codec::H264, &h264));
        assert_eq!(parameter_sets(Codec::H264, &h264), annexb(&[vec![0x67, 0x64, 0x00], vec![0x68, 0xEE]]));
    }

    #[test]
    fn splits_a_stream_into_pictures_in_any_chunking() {
        // Picture 1: VPS SPS PPS + IDR in two slices. Picture 2: one slice. Picture 3: AUD + slice.
        let p1 = annexb(&[hevc(32, false), hevc(33, false), hevc(34, false), hevc(19, true), hevc(19, false)]);
        let p2 = annexb(&[hevc(1, true)]);
        let p3 = annexb(&[hevc(35, false), hevc(1, true)]);
        let p4 = annexb(&[hevc(1, true)]);
        let stream: Vec<u8> = [p1.clone(), p2.clone(), p3.clone(), p4].concat();
        for chunk in [1, 2, 3, 5, 7, stream.len()] {
            let mut s = AuSplitter::new(Codec::Hevc);
            let mut aus = Vec::new();
            for c in stream.chunks(chunk) {
                aus.extend(s.push(c));
            }
            assert_eq!(aus, vec![p1.clone(), p2.clone(), p3.clone()], "chunk size {chunk}");
        }
    }
}
