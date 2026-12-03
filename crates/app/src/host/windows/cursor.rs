//! The pointer's shape, for the viewer to draw as its own pointer (Desktop Duplication leaves
//! the pointer out of the picture). DXGI hands it over in one of three forms; all become
//! straight-alpha RGBA here.
//!
//! The old monochrome and masked shapes can invert what's under them (the text I-beam does):
//! an image can't, so those pixels are drawn black, with a white outline to show on dark
//! backgrounds too.

/// DXGI_OUTDUPL_POINTER_SHAPE_TYPE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 1 bpp: an AND mask, then an XOR mask below it (`height` counts both).
    Monochrome,
    /// 32 bpp BGRA with alpha.
    Color,
    /// 32 bpp BGR, with the top byte a mask: 0 draws the colour, 0xFF XORs it with the screen.
    MaskedColor,
}

impl Kind {
    pub fn from_dxgi(t: u32) -> Option<Kind> {
        match t {
            1 => Some(Kind::Monochrome),
            2 => Some(Kind::Color),
            4 => Some(Kind::MaskedColor),
            _ => None,
        }
    }
}

/// A pointer shape as DXGI gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raw {
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub data: Vec<u8>,
}

/// Straight-alpha RGBA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: Vec<u8>,
}

/// The pointer as RGBA. None if the data is short or the shape empty.
pub fn convert(raw: &Raw) -> Option<Image> {
    let w = raw.width as usize;
    let h = match raw.kind {
        Kind::Monochrome => raw.height as usize / 2,
        _ => raw.height as usize,
    };
    let pitch = raw.pitch as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let rows = if raw.kind == Kind::Monochrome { 2 * h } else { h };
    let row_len = if raw.kind == Kind::Monochrome { w.div_ceil(8) } else { w * 4 };
    if pitch < row_len || raw.data.len() < (rows - 1) * pitch + row_len {
        return None;
    }
    let mut rgba = vec![0u8; w * h * 4];
    // Pixels that invert the screen.
    let mut invert = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            match raw.kind {
                Kind::Monochrome => {
                    let bit = |row: usize| raw.data[row * pitch + x / 8] & (0x80 >> (x % 8)) != 0;
                    let (and, xor) = (bit(y), bit(y + h));
                    match (and, xor) {
                        (false, false) => rgba[o..o + 4].copy_from_slice(&[0, 0, 0, 255]),
                        (false, true) => rgba[o..o + 4].copy_from_slice(&[255, 255, 255, 255]),
                        (true, false) => {}
                        (true, true) => invert[y * w + x] = true,
                    }
                }
                Kind::Color | Kind::MaskedColor => {
                    let p = &raw.data[y * pitch + x * 4..y * pitch + x * 4 + 4];
                    let (b, g, r, a) = (p[0], p[1], p[2], p[3]);
                    if raw.kind == Kind::Color {
                        rgba[o..o + 4].copy_from_slice(&[r, g, b, a]);
                    } else if a == 0 {
                        rgba[o..o + 4].copy_from_slice(&[r, g, b, 255]);
                    } else if (r, g, b) != (0, 0, 0) {
                        invert[y * w + x] = true;
                    }
                }
            }
        }
    }
    if invert.iter().any(|&i| i) {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if invert[i] {
                    rgba[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 0, 255]);
                    continue;
                }
                if rgba[i * 4 + 3] != 0 {
                    continue;
                }
                let near = (y.saturating_sub(1)..(y + 2).min(h))
                    .any(|ny| (x.saturating_sub(1)..(x + 2).min(w)).any(|nx| invert[ny * w + nx]));
                if near {
                    rgba[i * 4..i * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
    }
    Some(Image {
        width: w as u32,
        height: h as u32,
        hot_x: raw.hot_x.min(w as u32 - 1),
        hot_y: raw.hot_y.min(h as u32 - 1),
        rgba,
    })
}

/// The image at `scale` times its size (bilinear, weighting colour by alpha so transparent
/// pixels don't darken the edges), at most 256 pixels a side.
pub fn scale(img: &Image, scale: f32) -> Image {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let w = ((sw as f32 * scale).round() as usize).clamp(1, 256);
    let h = ((sh as f32 * scale).round() as usize).clamp(1, 256);
    if (w, h) == (sw, sh) {
        return img.clone();
    }
    let mut rgba = vec![0u8; w * h * 4];
    let sample = |x: usize, y: usize, c: usize| img.rgba[(y.min(sh - 1) * sw + x.min(sw - 1)) * 4 + c] as f32;
    for y in 0..h {
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sw as f32 / w as f32 - 0.5).max(0.0);
            let fy = ((y as f32 + 0.5) * sh as f32 / h as f32 - 0.5).max(0.0);
            let (x0, y0) = (fx as usize, fy as usize);
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let mut px = [0f32; 4];
            for (dx, dy, wgt) in
                [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)]
            {
                let a = sample(x0 + dx, y0 + dy, 3) * wgt;
                for (c, v) in px.iter_mut().take(3).enumerate() {
                    *v += sample(x0 + dx, y0 + dy, c) * a;
                }
                px[3] += a;
            }
            let o = (y * w + x) * 4;
            if px[3] > 0.0 {
                for c in 0..3 {
                    rgba[o + c] = (px[c] / px[3]).round().min(255.0) as u8;
                }
            }
            rgba[o + 3] = px[3].round().min(255.0) as u8;
        }
    }
    Image {
        width: w as u32,
        height: h as u32,
        hot_x: ((img.hot_x as f32 * w as f32 / sw as f32).round() as u32).min(w as u32 - 1),
        hot_y: ((img.hot_y as f32 * h as f32 / sh as f32).round() as u32).min(h as u32 - 1),
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &Image, x: usize, y: usize) -> [u8; 4] {
        let o = (y * img.width as usize + x) * 4;
        img.rgba[o..o + 4].try_into().unwrap()
    }

    #[test]
    fn monochrome_masks_become_rgba() {
        // 8×2: AND mask rows then XOR mask rows, one byte each. Pixels 0-1 black, 2-3 white,
        // 4-5 transparent, 6-7 inverting.
        let and = 0b0000_1111;
        let xor = 0b0011_0011;
        let raw = Raw {
            kind: Kind::Monochrome,
            width: 8,
            height: 4,
            pitch: 1,
            hot_x: 3,
            hot_y: 9,
            data: vec![and, and, xor, xor],
        };
        let img = convert(&raw).unwrap();
        assert_eq!((img.width, img.height, img.hot_x, img.hot_y), (8, 2, 3, 1));
        assert_eq!(px(&img, 0, 0), [0, 0, 0, 255]);
        assert_eq!(px(&img, 2, 1), [255, 255, 255, 255]);
        // Inverting pixels are black; the transparent ones beside them get a white outline.
        assert_eq!(px(&img, 6, 0), [0, 0, 0, 255]);
        assert_eq!(px(&img, 5, 0), [255, 255, 255, 255]);
        assert_eq!(px(&img, 4, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn colour_shapes_swap_to_rgba() {
        // 2×1, with a padded pitch: BGRA.
        let raw = Raw {
            kind: Kind::Color,
            width: 2,
            height: 1,
            pitch: 12,
            hot_x: 0,
            hot_y: 0,
            data: vec![10, 20, 30, 128, 1, 2, 3, 0, 9, 9, 9, 9],
        };
        let img = convert(&raw).unwrap();
        assert_eq!(px(&img, 0, 0), [30, 20, 10, 128]);
        assert_eq!(px(&img, 1, 0), [3, 2, 1, 0]);
    }

    #[test]
    fn masked_colour_shapes() {
        // Opaque red; XOR with black (no change: transparent); XOR with white (inverts).
        let raw = Raw {
            kind: Kind::MaskedColor,
            width: 3,
            height: 1,
            pitch: 12,
            hot_x: 1,
            hot_y: 0,
            data: vec![0, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255, 255],
        };
        let img = convert(&raw).unwrap();
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&img, 1, 0), [255, 255, 255, 255]); // outline beside the inverting pixel
        assert_eq!(px(&img, 2, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn short_data_is_refused() {
        let raw = Raw { kind: Kind::Color, width: 4, height: 4, pitch: 16, hot_x: 0, hot_y: 0, data: vec![0; 40] };
        assert!(convert(&raw).is_none());
    }

    #[test]
    fn scaling_keeps_colour_and_moves_the_hot_spot() {
        let img = Image { width: 2, height: 2, hot_x: 1, hot_y: 1, rgba: [[200, 100, 50, 255]; 4].concat() };
        let big = scale(&img, 1.5);
        assert_eq!((big.width, big.height, big.hot_x, big.hot_y), (3, 3, 2, 2));
        assert!(big.rgba.chunks(4).all(|p| p == [200, 100, 50, 255]));
        assert_eq!(scale(&img, 1.0), img);
        // A half-transparent edge doesn't turn the colour darker.
        let edge = Image { width: 2, height: 1, hot_x: 0, hot_y: 0, rgba: vec![255, 0, 0, 255, 0, 0, 0, 0] };
        let s = scale(&edge, 2.0);
        assert!(s.rgba.chunks(4).filter(|p| p[3] > 0).all(|p| p[0] == 255));
    }
}
