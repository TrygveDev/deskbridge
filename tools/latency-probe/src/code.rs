//! The time code: one row of black and white modules that survives video compression and
//! scaling, and a decoder that finds it anywhere on a screen capture.
//!
//! Layout, in modules (1 = black), with at least 2 white modules of quiet zone either side:
//!
//! ```text
//!   start      24-bit ms value (MSB first)   CRC-8        stop
//!   1 1 0 1    v v v ... v                   c ... c      1 0 1 1
//! ```
//!
//! 40 modules in all. The start bar's first run is always exactly 2 black modules (quiet
//! zone before it, white after) and the stop bar's last run likewise, so the decoder can find
//! both ends whatever the data is, and from their distance get the module size: the code can
//! be scaled by any factor. Each module is sampled across its middle half and compared with
//! a threshold half-way between the code's own black and white, so blur, limited-range colour
//! and gamma don't matter. The CRC, agreement between scanlines and the plausibility check in
//! `watch` keep half-updated or blended frames out.

/// Modules in the code, quiet zones not included.
pub const MODULES: usize = 40;
/// White modules wanted either side.
pub const QUIET: usize = 2;
/// Bits of milliseconds carried: wraps every 4.66 hours.
pub const VALUE_BITS: u32 = 24;
pub const VALUE_MASK: u32 = (1 << VALUE_BITS) - 1;

const START: [bool; 4] = [true, true, false, true];
const STOP: [bool; 4] = [true, false, true, true];

/// CRC-8 (polynomial 0x07) of the value's three bytes.
fn crc8(value: u32) -> u8 {
    let mut crc = 0u8;
    for byte in [(value >> 16) as u8, (value >> 8) as u8, value as u8] {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// The 40 modules for `value` (only its low 24 bits are kept); `true` is black.
pub fn modules(value: u32) -> [bool; MODULES] {
    let value = value & VALUE_MASK;
    let mut m = [false; MODULES];
    m[..4].copy_from_slice(&START);
    for i in 0..24 {
        m[4 + i] = value >> (23 - i) & 1 == 1;
    }
    let crc = crc8(value);
    for i in 0..8 {
        m[28 + i] = crc >> (7 - i) & 1 == 1;
    }
    m[36..].copy_from_slice(&STOP);
    m
}

/// A view of a captured image: 8-bit grey (`bpp` 1) or BGRA (`bpp` 4).
pub struct Image<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    /// Bytes from one row to the next.
    pub stride: usize,
    pub bpp: usize,
}

impl Image<'_> {
    /// Luma (BT.601-ish, integer) of row `y`, columns `x0..x1`, into `out`.
    pub fn row_luma(&self, y: usize, x0: usize, x1: usize, out: &mut Vec<u8>) {
        out.clear();
        let row = &self.data[y * self.stride..];
        if self.bpp == 1 {
            out.extend_from_slice(&row[x0..x1]);
        } else {
            for p in row[x0 * self.bpp..x1 * self.bpp].chunks_exact(self.bpp) {
                // B, G, R
                let l = (29 * p[0] as u32 + 150 * p[1] as u32 + 77 * p[2] as u32) >> 8;
                out.push(l as u8);
            }
        }
    }
}

/// One code read off one scanline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub value: u32,
    /// Left edge of the start bar and right edge of the stop bar, in image columns.
    pub x0: f32,
    pub x1: f32,
    pub y: usize,
}

impl Hit {
    pub fn module(&self) -> f32 {
        (self.x1 - self.x0) / MODULES as f32
    }
}

#[derive(Clone, Copy)]
struct Run {
    black: bool,
    start: usize,
    len: usize,
}

/// Mean of `l` over `[a, b)`, clamped to the row.
fn mean(l: &[u8], a: f32, b: f32) -> f32 {
    let a = (a.round().max(0.0) as usize).min(l.len().saturating_sub(1));
    let b = (b.round() as usize).clamp(a + 1, l.len());
    l[a..b].iter().map(|&v| v as u32).sum::<u32>() as f32 / (b - a) as f32
}

/// Every code on one row of luma, `offset` being the row's first column in the image.
pub fn decode_row(l: &[u8], y: usize, offset: usize, hits: &mut Vec<Hit>) {
    if l.len() < MODULES * 2 {
        return;
    }
    let mut runs: Vec<Run> = Vec::with_capacity(64);
    let mut start = 0;
    let mut black = l[0] < 128;
    for (i, &v) in l.iter().enumerate().skip(1) {
        let b = v < 128;
        if b != black {
            runs.push(Run {
                black,
                start,
                len: i - start,
            });
            start = i;
            black = b;
        }
    }
    runs.push(Run {
        black,
        start,
        len: l.len() - start,
    });

    let mut i = 1;
    while i + 2 < runs.len() {
        let (q, s, w) = (runs[i - 1], runs[i], runs[i + 1]);
        // Start: quiet white, 2 black modules, 1 white.
        let u = s.len as f32 / 2.0;
        let plausible = s.black
            && s.len >= 4
            && q.len as f32 >= u * 1.2
            && (w.len as f32) >= u * 0.4
            && (w.len as f32) <= u * 1.6;
        if !plausible {
            i += 1;
            continue;
        }
        let x0 = s.start as f32;
        let want = x0 + MODULES as f32 * u;
        let mut found = None;
        // Stop: 1 black, 1 white, 2 black ending near `want`, then quiet white.
        for j in i + 2..runs.len() - 1 {
            let e = runs[j];
            let end = (e.start + e.len) as f32;
            if end > want + 6.0 * u + 4.0 {
                break;
            }
            if !e.black || (end - want).abs() > 5.0 * u + 3.0 {
                continue;
            }
            let (gap, after) = (runs[j - 1], runs[j + 1]);
            let ok_len =
                (e.len as f32) >= s.len as f32 * 0.6 && (e.len as f32) <= s.len as f32 * 1.6;
            if ok_len
                && !gap.black
                && (after.len as f32) >= u * 1.2
                && let Some(hit) = sample(l, x0, end, y, offset)
            {
                found = Some((j, hit));
                break;
            }
        }
        match found {
            Some((j, hit)) => {
                hits.push(hit);
                i = j + 1;
            }
            None => i += 1,
        }
    }
}

/// Reads the 40 modules between `x0` and `x1`; `None` unless the bars and the CRC check out.
fn sample(l: &[u8], x0: f32, x1: f32, y: usize, offset: usize) -> Option<Hit> {
    let u = (x1 - x0) / MODULES as f32;
    if u < 2.0 {
        return None;
    }
    let at = |k: usize| mean(l, x0 + (k as f32 + 0.25) * u, x0 + (k as f32 + 0.75) * u);
    // The code's own black and white: the bars' wide runs and the white module after the start.
    let dark = (at(0) + at(1) + at(38) + at(39)) / 4.0;
    let light = (at(2) + at(37)) / 2.0;
    if light - dark < 40.0 {
        return None;
    }
    let threshold = (dark + light) / 2.0;
    // Every module must be clearly black or white: blurred clutter has greys everywhere.
    let margin = (light - dark) * 0.2;
    let mut m = [false; MODULES];
    for (k, v) in m.iter_mut().enumerate() {
        let a = at(k);
        if (a - threshold).abs() < margin {
            return None;
        }
        *v = a < threshold;
    }
    if m[..4] != START || m[36..] != STOP {
        return None;
    }
    let mut value = 0u32;
    for &b in &m[4..28] {
        value = value << 1 | b as u32;
    }
    let mut crc = 0u8;
    for &b in &m[28..36] {
        crc = crc << 1 | b as u8;
    }
    (crc == crc8(value)).then_some(Hit {
        value,
        x0: x0 + offset as f32,
        x1: x1 + offset as f32,
        y,
    })
}

/// Where a code was last seen, so later frames need only look there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// Searches the whole image (every `step`-th row) for codes; returns the value read on the
/// most rows (at least two), and the region around it.
pub fn search(img: &Image, step: usize) -> Option<(u32, Region)> {
    let mut hits = Vec::new();
    let mut l = Vec::with_capacity(img.width);
    let mut y = step / 2;
    while y < img.height {
        img.row_luma(y, 0, img.width, &mut l);
        decode_row(&l, y, 0, &mut hits);
        y += step;
    }
    // A real code is several rows tall: two rows must agree.
    let value = majority(&hits)?;
    if hits.iter().filter(|h| h.value == value).count() < 2 {
        return None;
    }
    let first = hits.iter().copied().find(|h| h.value == value)?;
    // How tall is it? Walk up and down from the first row that read it.
    let u = first.module();
    let pad = u * (QUIET as f32 + 0.5);
    let (a, b) = (
        (first.x0 - pad).max(0.0) as usize,
        ((first.x1 + pad) as usize).min(img.width),
    );
    let reads = |y: usize, l: &mut Vec<u8>| {
        let mut h = Vec::new();
        img.row_luma(y, a, b, l);
        decode_row(l, y, a, &mut h);
        h.iter().any(|h| h.value == value)
    };
    let dy = ((u / 4.0) as usize).max(1);
    let (mut top, mut bottom) = (first.y, first.y);
    while top >= dy && reads(top - dy, &mut l) {
        top -= dy;
    }
    while bottom + dy < img.height && reads(bottom + dy, &mut l) {
        bottom += dy;
    }
    let margin = (u * QUIET as f32).ceil() as usize + 4;
    let x = (first.x0 as usize).saturating_sub(margin);
    let x_end = ((first.x1.ceil() as usize) + margin).min(img.width);
    let y0 = top.saturating_sub(dy);
    let y_end = (bottom + dy + 1).min(img.height);
    Some((
        value,
        Region {
            x,
            y: y0,
            w: x_end - x,
            h: y_end - y0,
        },
    ))
}

/// Reads the code inside `region` (coordinates in `img`) on up to `rows` scanlines across
/// its middle. Needs two rows to agree, or the only row read when `rows` is 1.
pub fn read_region(img: &Image, region: Region, rows: usize) -> Option<u32> {
    let mut hits = Vec::new();
    let mut l = Vec::with_capacity(region.w);
    let x_end = (region.x + region.w).min(img.width);
    for k in 0..rows {
        let y = region.y + region.h * (2 * k + 1) / (2 * rows);
        if y >= img.height {
            break;
        }
        img.row_luma(y, region.x, x_end, &mut l);
        decode_row(&l, y, region.x, &mut hits);
    }
    let value = majority(&hits)?;
    let agree = hits.iter().filter(|h| h.value == value).count();
    (agree >= 2.min(rows)).then_some(value)
}

fn majority(hits: &[Hit]) -> Option<u32> {
    let mut best: Option<(u32, usize)> = None;
    for h in hits {
        let n = hits.iter().filter(|o| o.value == h.value).count();
        if best.is_none_or(|(_, m)| n > m) {
            best = Some((h.value, n));
        }
    }
    best.map(|(v, _)| v)
}

/// Draws the code for `value` into an 8-bit grey image at (`x`, `y`), `module` pixels per
/// module and `height` tall, quiet zones included (so it takes `(40 + 4) * module` pixels).
pub fn draw(
    img: &mut [u8],
    width: usize,
    value: u32,
    x: usize,
    y: usize,
    module: usize,
    height: usize,
) {
    let m = modules(value);
    for row in y..y + height {
        let line = &mut img[row * width..(row + 1) * width];
        for k in 0..MODULES + 2 * QUIET {
            let black = (QUIET..QUIET + MODULES).contains(&k) && m[k - QUIET];
            let v = if black { 0 } else { 255 };
            line[x + k * module..x + (k + 1) * module].fill(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(data: &[u8], width: usize, height: usize) -> Image<'_> {
        Image {
            data,
            width,
            height,
            stride: width,
            bpp: 1,
        }
    }

    #[test]
    fn crc_differs_for_neighbours() {
        assert_ne!(crc8(1), crc8(2));
        assert_ne!(modules(0x123456), modules(0x123457));
    }

    #[test]
    fn round_trip_crisp() {
        let (w, h) = (1200, 100);
        for value in [0, 1, 0xFFFFFF, 0xAAAAAA, 0x555555, 123_456, 9_999_999] {
            let mut img = vec![255u8; w * h];
            draw(&mut img, w, value, 30, 20, 24, 60);
            let (v, r) = search(&grey(&img, w, h), 4).expect("found");
            assert_eq!(v, value);
            // The region spans the code's full height (rows 20..80) and both quiet zones.
            assert!(r.y <= 22 && r.y + r.h >= 78, "{r:?}");
            assert!(r.x <= 30 && r.x + r.w >= 30 + 44 * 24, "{r:?}");
            assert_eq!(read_region(&grey(&img, w, h), r, 5), Some(value));
        }
    }

    #[test]
    fn two_codes_on_one_row() {
        let (w, h) = (2400, 60);
        let mut img = vec![255u8; w * h];
        draw(&mut img, w, 42, 0, 0, 24, 60);
        draw(&mut img, w, 4242, 1100, 0, 24, 60);
        let mut l = Vec::new();
        let mut hits = Vec::new();
        grey(&img, w, h).row_luma(30, 0, w, &mut l);
        decode_row(&l, 30, 0, &mut hits);
        let values: Vec<u32> = hits.iter().map(|h| h.value).collect();
        assert_eq!(values, vec![42, 4242]);
    }

    #[test]
    fn nothing_in_noise() {
        let (w, h) = (1024, 256);
        let mut seed = 7u32;
        let img: Vec<u8> = (0..w * h)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // Blocky noise: runs of black and white, like text or a busy desktop.
                if seed.is_multiple_of(3) { 0 } else { 255 }
            })
            .collect();
        assert!(search(&grey(&img, w, h), 1).is_none());
    }
}
