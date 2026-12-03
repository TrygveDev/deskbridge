//! I420 (what OpenH264 hands out) to BGRA (what gpui's image atlas takes), BT.709 limited
//! range as the Mac encodes it. Fixed-point integer maths, a band of rows per thread.
//!
//! `half` also halves the picture (each output pixel the mean of a 2x2 block of luma, and the
//! chroma sample that covers exactly that block): a quarter of the work and of the upload when
//! the window shows the picture at half size or less anyway.

/// One decoded picture's planes.
pub struct Planes<'a> {
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    /// Bytes per row of luma, and of each chroma plane.
    pub y_stride: usize,
    pub uv_stride: usize,
    pub width: usize,
    pub height: usize,
}

// BT.709, limited range, 16.16 fixed point.
const CY: i32 = 76_309; // 255 / 219
const CRV: i32 = 117_489; // 1.5748 * 255 / 224
const CGU: i32 = 13_975; // 0.1873 * 255 / 224
const CGV: i32 = 34_925; // 0.4681 * 255 / 224
const CBU: i32 = 138_438; // 1.8556 * 255 / 224
const ROUND: i32 = 1 << 15;

#[inline(always)]
fn clamp(v: i32) -> u8 {
    (v >> 16).clamp(0, 255) as u8
}

#[inline(always)]
fn put(out: &mut [u8], y: u8, (r, g, b): (i32, i32, i32)) {
    let l = (y as i32 - 16) * CY + ROUND;
    out[0] = clamp(l + b);
    out[1] = clamp(l + g);
    out[2] = clamp(l + r);
    out[3] = 255;
}

#[inline(always)]
fn chroma(u: u8, v: u8) -> (i32, i32, i32) {
    let (u, v) = (u as i32 - 128, v as i32 - 128);
    (CRV * v, -CGU * u - CGV * v, CBU * u)
}

/// The output size for these planes.
pub fn out_size(width: usize, height: usize, half: bool) -> (usize, usize) {
    if half { (width / 2, height / 2) } else { (width, height) }
}

fn row_full(p: &Planes, row: usize, out: &mut [u8]) {
    let w = p.width;
    let y = &p.y[row * p.y_stride..][..w];
    let c = (row / 2) * p.uv_stride;
    let u = &p.u[c..][..w.div_ceil(2)];
    let v = &p.v[c..][..w.div_ceil(2)];
    let pairs = w / 2;
    for (((o, yy), &u), &v) in out[..pairs * 8].chunks_exact_mut(8).zip(y.chunks_exact(2)).zip(u).zip(v) {
        let k = chroma(u, v);
        put(&mut o[..4], yy[0], k);
        put(&mut o[4..], yy[1], k);
    }
    if w % 2 == 1 {
        put(&mut out[(w - 1) * 4..w * 4], y[w - 1], chroma(u[pairs], v[pairs]));
    }
}

fn row_half(p: &Planes, row: usize, out: &mut [u8]) {
    let w = p.width / 2;
    let y0 = &p.y[2 * row * p.y_stride..][..2 * w];
    let y1 = &p.y[(2 * row + 1) * p.y_stride..][..2 * w];
    let u = &p.u[row * p.uv_stride..][..w];
    let v = &p.v[row * p.uv_stride..][..w];
    for ((((o, a), b), &u), &v) in out[..w * 4].chunks_exact_mut(4).zip(y0.chunks_exact(2)).zip(y1.chunks_exact(2)).zip(u).zip(v) {
        let y = ((a[0] as u16 + a[1] as u16 + b[0] as u16 + b[1] as u16 + 2) / 4) as u8;
        put(o, y, chroma(u, v));
    }
}

/// Converts into `out` (out_size(..) pixels, 4 bytes each), on up to `threads` threads.
pub fn to_bgra(p: &Planes, half: bool, out: &mut [u8], threads: usize) {
    let (w, h) = out_size(p.width, p.height, half);
    let stride = w * 4;
    assert!(out.len() >= stride * h, "output too small");
    if w == 0 || h == 0 {
        return;
    }
    let row = |r: usize, o: &mut [u8]| if half { row_half(p, r, o) } else { row_full(p, r, o) };
    let threads = threads.clamp(1, h);
    let band = h.div_ceil(threads);
    if threads == 1 {
        for (r, o) in out[..stride * h].chunks_exact_mut(stride).enumerate() {
            row(r, o);
        }
        return;
    }
    std::thread::scope(|s| {
        for (i, chunk) in out[..stride * h].chunks_mut(band * stride).enumerate() {
            let row = &row;
            s.spawn(move || {
                for (r, o) in chunk.chunks_exact_mut(stride).enumerate() {
                    row(i * band + r, o);
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes<'a>(y: &'a [u8], u: &'a [u8], v: &'a [u8], w: usize, h: usize) -> Planes<'a> {
        Planes { y, u, v, y_stride: w, uv_stride: w.div_ceil(2), width: w, height: h }
    }

    #[test]
    fn black_white_and_grey() {
        for (luma, want) in [(16u8, 0u8), (235, 255), (126, 128)] {
            let (w, h) = (4, 2);
            let y = vec![luma; w * h];
            let c = vec![128u8; 2 * 1];
            let mut out = vec![0u8; w * h * 4];
            to_bgra(&planes(&y, &c, &c, w, h), false, &mut out, 1);
            for px in out.chunks_exact(4) {
                assert!(px[..3].iter().all(|&v| v.abs_diff(want) <= 1), "{luma}: {px:?}");
                assert_eq!(px[3], 255);
            }
        }
    }

    #[test]
    fn primaries_land_in_the_right_channels() {
        // BT.709 limited red: Y 63, U 102, V 240.
        let (y, u, v) = ([63u8; 4], [102u8], [240u8]);
        let mut out = [0u8; 16];
        to_bgra(&planes(&y, &u, &v, 2, 2), false, &mut out, 1);
        let (b, g, r) = (out[0], out[1], out[2]);
        assert!(r >= 250 && g <= 5 && b <= 5, "{b} {g} {r}");
    }

    #[test]
    fn threads_and_odd_sizes_agree() {
        let (w, h) = (37usize, 23usize);
        let y: Vec<u8> = (0..w * h).map(|i| (i * 7 % 256) as u8).collect();
        let cw = w.div_ceil(2);
        let ch = h.div_ceil(2);
        let u: Vec<u8> = (0..cw * ch).map(|i| (i * 13 % 256) as u8).collect();
        let v: Vec<u8> = (0..cw * ch).map(|i| (i * 29 % 256) as u8).collect();
        let p = planes(&y, &u, &v, w, h);
        for half in [false, true] {
            let (ow, oh) = out_size(w, h, half);
            let mut one = vec![0u8; ow * oh * 4];
            let mut four = vec![0u8; ow * oh * 4];
            to_bgra(&p, half, &mut one, 1);
            to_bgra(&p, half, &mut four, 4);
            assert_eq!(one, four);
        }
    }

    #[test]
    fn half_averages_luma() {
        // 4x2: left block 16s and 235s mixed (mean 125.5 -> 126), right block white.
        let y = [16u8, 235, 235, 235, 16, 235, 235, 235];
        let c = [128u8, 128];
        let mut out = [0u8; 8];
        to_bgra(&planes(&y, &c, &c, 4, 2), true, &mut out, 1);
        assert!(out[0].abs_diff(128) <= 1, "{:?}", &out[..4]);
        assert_eq!(out[4], 255);
    }
}
