//! `latency-probe self-test`: draws time codes into images, puts them through what a remote
//! desktop app might do to them (scaling, blur, JPEG-like block quantisation, noise), and
//! checks they still read back right.

use crate::code::{self, Image, MODULES, QUIET};

/// A grey image.
#[derive(Clone)]
pub struct Grey {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Grey {
    pub fn image(&self) -> Image<'_> {
        Image {
            data: &self.px,
            width: self.w,
            height: self.h,
            stride: self.w,
            bpp: 1,
        }
    }
}

/// Tiny deterministic generator (xorshift), so the test needs no crates and repeats exactly.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// A busy grey background (blocks of random brightness, like windows and text) with a code
/// for `value` at `module` px per module somewhere in it.
pub fn scene(value: u32, module: usize, rng: &mut Rng) -> Grey {
    let code_w = (MODULES + 2 * QUIET) * module;
    let (w, h) = (code_w + 200, module * 3 + 160);
    let mut px = vec![0u8; w * h];
    for by in (0..h).step_by(16) {
        for bx in (0..w).step_by(16) {
            let v = (rng.next() % 256) as u8;
            for y in by..(by + 16).min(h) {
                px[y * w + bx..y * w + (bx + 16).min(w)].fill(v);
            }
        }
    }
    let x = 40 + (rng.next() % 120) as usize;
    let y = 40 + (rng.next() % 80) as usize;
    code::draw(&mut px, w, value, x, y, module, module * 3);
    Grey { w, h, px }
}

/// Resamples by `factor` (bilinear when enlarging, box-averaged when shrinking).
pub fn scale(img: &Grey, factor: f32) -> Grey {
    let (w, h) = (
        ((img.w as f32 * factor) as usize).max(1),
        ((img.h as f32 * factor) as usize).max(1),
    );
    let mut px = vec![0u8; w * h];
    let inv = 1.0 / factor;
    for y in 0..h {
        for x in 0..w {
            let v = if factor < 1.0 {
                // Average the source pixels this one covers.
                let (sx0, sx1) = (
                    (x as f32 * inv) as usize,
                    (((x + 1) as f32 * inv).ceil() as usize).min(img.w),
                );
                let (sy0, sy1) = (
                    (y as f32 * inv) as usize,
                    (((y + 1) as f32 * inv).ceil() as usize).min(img.h),
                );
                let mut sum = 0u32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        sum += img.px[sy * img.w + sx] as u32;
                    }
                }
                sum as f32 / ((sx1 - sx0) * (sy1 - sy0)).max(1) as f32
            } else {
                let fx = ((x as f32 + 0.5) * inv - 0.5).clamp(0.0, (img.w - 1) as f32);
                let fy = ((y as f32 + 0.5) * inv - 0.5).clamp(0.0, (img.h - 1) as f32);
                let (x0, y0) = (fx as usize, fy as usize);
                let (x1, y1) = ((x0 + 1).min(img.w - 1), (y0 + 1).min(img.h - 1));
                let (ax, ay) = (fx - x0 as f32, fy - y0 as f32);
                let p = |x: usize, y: usize| img.px[y * img.w + x] as f32;
                (p(x0, y0) * (1.0 - ax) + p(x1, y0) * ax) * (1.0 - ay)
                    + (p(x0, y1) * (1.0 - ax) + p(x1, y1) * ax) * ay
            };
            px[y * w + x] = v.round() as u8;
        }
    }
    Grey { w, h, px }
}

/// Gaussian blur with standard deviation `sigma` pixels.
pub fn blur(img: &Grey, sigma: f32) -> Grey {
    let r = (sigma * 3.0).ceil() as isize;
    let kernel: Vec<f32> = (-r..=r)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = kernel.iter().sum();
    let pass = |src: &[f32], w: usize, h: usize, horizontal: bool| -> Vec<f32> {
        let mut out = vec![0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (k, &kv) in kernel.iter().enumerate() {
                    let d = k as isize - r;
                    let (sx, sy) = if horizontal {
                        ((x as isize + d).clamp(0, w as isize - 1) as usize, y)
                    } else {
                        (x, (y as isize + d).clamp(0, h as isize - 1) as usize)
                    };
                    acc += src[sy * w + sx] * kv;
                }
                out[y * w + x] = acc / total;
            }
        }
        out
    };
    let f: Vec<f32> = img.px.iter().map(|&v| v as f32).collect();
    let f = pass(&pass(&f, img.w, img.h, true), img.w, img.h, false);
    Grey {
        w: img.w,
        h: img.h,
        px: f
            .iter()
            .map(|v| v.round().clamp(0.0, 255.0) as u8)
            .collect(),
    }
}

/// JPEG's luminance quantisation table.
const JPEG_Q: [f32; 64] = [
    16., 11., 10., 16., 24., 40., 51., 61., 12., 12., 14., 19., 26., 58., 60., 55., 14., 13., 16.,
    24., 40., 57., 69., 56., 14., 17., 22., 29., 51., 87., 80., 62., 18., 22., 37., 56., 68., 109.,
    103., 77., 24., 35., 55., 64., 81., 104., 113., 92., 49., 64., 78., 87., 103., 121., 120.,
    101., 72., 92., 95., 98., 112., 100., 103., 99.,
];

/// Compresses like JPEG at `quality` (1–100): 8×8 DCT, quantise, inverse DCT. Then adds
/// uniform noise of ±`noise`.
pub fn jpegish(img: &Grey, quality: u32, noise: f32, rng: &mut Rng) -> Grey {
    let q = quality.clamp(1, 100) as f32;
    let s = if q < 50.0 {
        5000.0 / q
    } else {
        200.0 - 2.0 * q
    } / 100.0;
    let table: Vec<f32> = JPEG_Q.iter().map(|&v| (v * s).max(1.0)).collect();
    let cos: Vec<f32> = (0..64)
        .map(|i| {
            let (x, u) = (i / 8, i % 8);
            ((2 * x + 1) as f32 * u as f32 * std::f32::consts::PI / 16.0).cos()
        })
        .collect();
    let c = |u: usize| {
        if u == 0 {
            std::f32::consts::FRAC_1_SQRT_2
        } else {
            1.0
        }
    };
    let mut out = img.px.clone();
    for by in (0..img.h).step_by(8) {
        for bx in (0..img.w).step_by(8) {
            let mut block = [0f32; 64];
            for y in 0..8 {
                for x in 0..8 {
                    let (sx, sy) = ((bx + x).min(img.w - 1), (by + y).min(img.h - 1));
                    block[y * 8 + x] = img.px[sy * img.w + sx] as f32 - 128.0;
                }
            }
            let mut coef = [0f32; 64];
            for v in 0..8 {
                for u in 0..8 {
                    let mut acc = 0.0;
                    for y in 0..8 {
                        for x in 0..8 {
                            acc += block[y * 8 + x] * cos[x * 8 + u] * cos[y * 8 + v];
                        }
                    }
                    let f = 0.25 * c(u) * c(v) * acc;
                    let qv = table[v * 8 + u];
                    coef[v * 8 + u] = (f / qv).round() * qv;
                }
            }
            for y in 0..8 {
                for x in 0..8 {
                    if by + y >= img.h || bx + x >= img.w {
                        continue;
                    }
                    let mut acc = 0.0;
                    for v in 0..8 {
                        for u in 0..8 {
                            acc += c(u) * c(v) * coef[v * 8 + u] * cos[x * 8 + u] * cos[y * 8 + v];
                        }
                    }
                    let n = (rng.unit() * 2.0 - 1.0) * noise;
                    out[(by + y) * img.w + bx + x] =
                        (0.25 * acc + 128.0 + n).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    Grey {
        w: img.w,
        h: img.h,
        px: out,
    }
}

/// One way of mangling the picture.
pub struct Case {
    pub name: &'static str,
    pub module: usize,
    pub scale: f32,
    pub sigma: f32,
    pub quality: u32,
    pub noise: f32,
}

pub const CASES: &[Case] = &[
    Case {
        name: "crisp, 24 px modules",
        module: 24,
        scale: 1.0,
        sigma: 0.0,
        quality: 0,
        noise: 0.0,
    },
    Case {
        name: "downscale ×0.5, blur σ1.5, JPEG q30, noise ±12",
        module: 32,
        scale: 0.5,
        sigma: 1.5,
        quality: 30,
        noise: 12.0,
    },
    Case {
        name: "downscale ×0.5 of 24 px, blur σ1, JPEG q20",
        module: 24,
        scale: 0.5,
        sigma: 1.0,
        quality: 20,
        noise: 8.0,
    },
    Case {
        name: "downscale ×0.37, blur σ1, JPEG q40",
        module: 32,
        scale: 0.37,
        sigma: 1.0,
        quality: 40,
        noise: 6.0,
    },
    Case {
        name: "downscale ×0.75, blur σ2.5, JPEG q15, noise ±20",
        module: 24,
        scale: 0.75,
        sigma: 2.5,
        quality: 15,
        noise: 20.0,
    },
    Case {
        name: "upscale ×1.33, blur σ2, JPEG q25",
        module: 24,
        scale: 1.33,
        sigma: 2.0,
        quality: 25,
        noise: 10.0,
    },
];

/// Draws, degrades and decodes `value` per `case`; the value read, if any.
pub fn run_case(case: &Case, value: u32, rng: &mut Rng) -> Option<u32> {
    let mut img = scene(value, case.module, rng);
    if case.scale != 1.0 {
        img = scale(&img, case.scale);
    }
    if case.sigma > 0.0 {
        img = blur(&img, case.sigma);
    }
    if case.quality > 0 {
        img = jpegish(&img, case.quality, case.noise, rng);
    }
    let (found, region) = code::search(&img.image(), 2)?;
    // Tracking must read it too.
    let tracked = code::read_region(&img.image(), region, 5)?;
    (found == tracked).then_some(found)
}

/// The `self-test` command: every case with many random values; fails if any is misread.
pub fn main() -> anyhow::Result<()> {
    let mut rng = Rng::new(0x5EED_1234);
    let mut failed = 0;
    for case in CASES {
        let trials = 40;
        let (mut ok, mut wrong) = (0, 0);
        for _ in 0..trials {
            let value = (rng.next() as u32) & code::VALUE_MASK;
            match run_case(case, value, &mut rng) {
                Some(v) if v == value => ok += 1,
                Some(_) => wrong += 1,
                None => {}
            }
        }
        let pass = ok == trials;
        println!(
            "{:<4} {:<50} {ok}/{trials} read, {wrong} wrong",
            if pass { "ok" } else { "FAIL" },
            case.name
        );
        failed += (!pass) as usize;
    }
    // And never a code where there is none.
    let mut false_hits = 0;
    for _ in 0..20 {
        let mut img = scene(0, 24, &mut rng);
        // Paint over the code.
        img.px
            .iter_mut()
            .skip(img.w * 30)
            .for_each(|p| *p = (rng.next() % 2 * 255) as u8);
        let img = jpegish(&blur(&img, 1.0), 30, 10.0, &mut rng);
        false_hits += code::search(&img.image(), 1).is_some() as usize;
    }
    println!(
        "{:<4} {:<50} {false_hits} false reads in 20 noise images",
        if false_hits == 0 { "ok" } else { "FAIL" },
        "noise only"
    );
    failed += (false_hits > 0) as usize;
    if failed > 0 {
        anyhow::bail!("{failed} self-test case(s) failed");
    }
    println!("self-test passed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_case_reads_back() {
        let mut rng = Rng::new(99);
        for case in CASES {
            for _ in 0..8 {
                let value = (rng.next() as u32) & code::VALUE_MASK;
                assert_eq!(
                    run_case(case, value, &mut rng),
                    Some(value),
                    "{}",
                    case.name
                );
            }
        }
    }

    #[test]
    fn scaling_keeps_size_right() {
        let img = Grey {
            w: 100,
            h: 50,
            px: vec![200; 5000],
        };
        let s = scale(&img, 0.5);
        assert_eq!((s.w, s.h), (50, 25));
        assert!(s.px.iter().all(|&v| v == 200));
        let b = blur(&img, 2.0);
        assert!(b.px.iter().all(|&v| v == 200));
    }
}
