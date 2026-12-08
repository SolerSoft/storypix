//! Clip frames arrive from ffmpeg as 4:2:0 YUV (well under half the bytes of RGBA, so
//! much quicker through the pipe) and are turned into opaque RGBA here.
//!
//! The input is always BT.709, video ("TV") range, with chroma sited left: the reader's
//! ffmpeg filter converts every clip to exactly that.

use rayon::prelude::*;

/// Bytes in one frame: a full-size Y plane, then quarter-size U and V planes.
pub fn frame_len(w: usize, h: usize) -> usize {
    w * h + 2 * (w / 2) * (h / 2)
}

/// `src` holds one frame of even size `w` x `h`; `rgba` receives `w * h` opaque pixels.
pub fn to_rgba(src: &[u8], w: usize, h: usize, rgba: &mut [u8]) {
    assert!((w | h) & 1 == 0 && src.len() == frame_len(w, h) && rgba.len() == w * h * 4);
    let (cw, ch) = (w / 2, h / 2);
    let (luma, chroma) = src.split_at(w * h);
    let (u, v) = chroma.split_at(cw * ch);
    rgba.par_chunks_mut(w * 4).enumerate().for_each(|(row, out)| {
        // Chroma rows sit between luma rows: blend the nearest two, 3:1 (values x4).
        let near = row / 2;
        let far = if row % 2 == 0 { near.saturating_sub(1) } else { (near + 1).min(ch - 1) };
        let line = |plane: &[u8]| -> Vec<i32> {
            let (a, b) = (&plane[near * cw..][..cw], &plane[far * cw..][..cw]);
            a.iter().zip(b).map(|(&a, &b)| 3 * a as i32 + b as i32).collect()
        };
        let (ul, vl) = (line(u), line(v));
        let y = &luma[row * w..][..w];
        for (i, (pair, y)) in out.chunks_exact_mut(8).zip(y.chunks_exact(2)).enumerate() {
            let next = (i + 1).min(cw - 1);
            // Chroma columns line up with even luma columns; odd ones are halfway (values x8).
            let (left, right) = pair.split_at_mut(4);
            put(left, y[0], 2 * ul[i], 2 * vl[i]);
            put(right, y[1], ul[i] + ul[next], vl[i] + vl[next]);
        }
    });
}

/// BT.709 video range to full-range RGB, in 16.16 fixed point. `u8x` and `v8x` are chroma values times 8.
#[inline]
fn put(px: &mut [u8], y: u8, u8x: i32, v8x: i32) {
    let y = (y as i32 - 16) * 76309 + (1 << 15);
    let (u, v) = (u8x - 128 * 8, v8x - 128 * 8);
    let clamp = |x: i32| (x >> 16).clamp(0, 255) as u8;
    px[0] = clamp(y + 14686 * v);
    px[1] = clamp(y - 1747 * u - 4366 * v);
    px[2] = clamp(y + 17305 * u);
    px[3] = 255;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_primaries() {
        // BT.709 video-range values of white, black, red, green and blue
        for (yuv, rgb) in [
            ([235, 128, 128], [255, 255, 255]),
            ([16, 128, 128], [0, 0, 0]),
            ([63, 102, 240], [255, 0, 0]),
            ([173, 42, 26], [0, 255, 0]),
            ([32, 240, 118], [0, 0, 255]),
        ] {
            let mut src = vec![yuv[0]; 16];
            src.extend([yuv[1]; 4]);
            src.extend([yuv[2]; 4]);
            let mut out = vec![0; 64];
            to_rgba(&src, 4, 4, &mut out);
            for px in out.chunks(4) {
                for c in 0..3 {
                    assert!((px[c] as i32 - rgb[c]).abs() <= 2, "{yuv:?} -> {px:?}, wanted {rgb:?}");
                }
                assert_eq!(px[3], 255);
            }
        }
    }
}
