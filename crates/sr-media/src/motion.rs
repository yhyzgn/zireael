use jpeg_encoder::{ColorType, Encoder};

use crate::exact_tiles::{
    expected_rgb_len, validate_dimensions, ExactError, BYTES_PER_PIXEL, TILE_SIZE,
};

pub const MOTION_DEFAULT_QUALITY: u8 = 78;
/// Dirty-tile threshold above which Auto mode switches from exact lossless tiles to H.264.
/// On 4K (2040 tiles of 64×64), 240 tiles (~12% area) keeps normal UI typing, menus, and
/// chat updates in crisp 4K lossless while still switching to H.264 for full-screen scroll/video.
pub const MOTION_DIRTY_TILE_THRESHOLD: usize = 240;

/// Counts differing 64x64 tiles between two same-size RGB24 buffers, stopping early at `stop_after`.
pub fn count_dirty_tiles_raw(
    a: &[u8],
    b: &[u8],
    width: u32,
    height: u32,
    stop_after: usize,
) -> usize {
    let stride = (width as usize) * BYTES_PER_PIXEL;
    let mut dirty = 0usize;
    let mut y = 0u32;
    while y < height {
        let th = TILE_SIZE.min(height - y) as usize;
        let mut x = 0u32;
        while x < width {
            let tw = TILE_SIZE.min(width - x) as usize;
            let row_bytes = tw * BYTES_PER_PIXEL;
            let mut differs = false;
            for dy in 0..th {
                let start = (y as usize + dy) * stride + (x as usize) * BYTES_PER_PIXEL;
                if a[start..start + row_bytes] != b[start..start + row_bytes] {
                    differs = true;
                    break;
                }
            }
            if differs {
                dirty += 1;
                if dirty >= stop_after {
                    return dirty;
                }
            }
            x += TILE_SIZE;
        }
        y += TILE_SIZE;
    }
    dirty
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum MediaMode {
    /// Exact RGB24 tiles for small updates, ½× Motion JPEG during large bursts, auto lossless settle.
    #[default]
    Auto = 0,
    /// Always bit-exact RGB24 tiles (legacy / color-critical work).
    Exact = 1,
    /// Prefer ½× Motion JPEG for lowest latency during motion/animation.
    Motion = 2,
}

impl MediaMode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Auto),
            1 => Some(Self::Exact),
            2 => Some(Self::Motion),
            _ => None,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedMotionFrame {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// Fast 2×2 box downsample for packed RGB24. Used during motion bursts to cut pixel count 4×
/// while preserving crisp UI legibility before the lossless exact settle frame arrives.
pub fn downsample_2x_rgb24(rgb24: &[u8], width: u32, height: u32) -> (u32, u32, Vec<u8>) {
    let dw = (width / 2).max(1);
    let dh = (height / 2).max(1);
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * BYTES_PER_PIXEL];
    let src_stride = (width as usize) * BYTES_PER_PIXEL;
    for dy in 0..dh as usize {
        let sy0 = (dy * 2).min(height as usize - 1);
        let sy1 = (sy0 + 1).min(height as usize - 1);
        let row0 = sy0 * src_stride;
        let row1 = sy1 * src_stride;
        let dst_row = dy * (dw as usize) * BYTES_PER_PIXEL;
        for dx in 0..dw as usize {
            let sx0 = (dx * 2).min(width as usize - 1);
            let sx1 = (sx0 + 1).min(width as usize - 1);
            let i00 = row0 + sx0 * 3;
            let i01 = row0 + sx1 * 3;
            let i10 = row1 + sx0 * 3;
            let i11 = row1 + sx1 * 3;
            let o = dst_row + dx * 3;
            for c in 0..3 {
                let sum = u16::from(rgb24[i00 + c])
                    + u16::from(rgb24[i01 + c])
                    + u16::from(rgb24[i10 + c])
                    + u16::from(rgb24[i11 + c]);
                out[o + c] = (sum >> 2) as u8;
            }
        }
    }
    (dw, dh, out)
}

/// Encodes a packed RGB24 frame into a pure-Rust JPEG suitable for low-latency motion streaming.
/// When `downsample` is true and the image is larger than 1080p, scales down 2× first.
pub fn encode_motion_jpeg(
    rgb24: &[u8],
    width: u32,
    height: u32,
    downsample: bool,
    quality: u8,
) -> Result<EncodedMotionFrame, ExactError> {
    validate_dimensions(width, height)?;
    let expected = expected_rgb_len(width, height)?;
    if rgb24.len() != expected {
        return Err(ExactError::InvalidBufferLen {
            expected,
            actual: rgb24.len(),
        });
    }

    let use_down = downsample && (width > 1920 || height > 1920);
    let (ew, eh, owned);
    let src: &[u8] = if use_down {
        let (dw, dh, ds) = downsample_2x_rgb24(rgb24, width, height);
        ew = dw;
        eh = dh;
        owned = ds;
        &owned
    } else {
        ew = width;
        eh = height;
        rgb24
    };

    let mut jpeg = Vec::with_capacity(src.len() / 24);
    let enc = Encoder::new(&mut jpeg, quality.clamp(30, 95));
    enc.encode(src, ew as u16, eh as u16, ColorType::Rgb)
        .map_err(|e| ExactError::Zstd(std::io::Error::other(e.to_string())))?;

    Ok(EncodedMotionFrame {
        width: ew,
        height: eh,
        jpeg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zune_jpeg::JpegDecoder;

    #[test]
    fn encodes_and_decodes_4k_motion_jpeg_downsampled() {
        let w = 3840u32;
        let h = 2160u32;
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = (y * w as usize + x) * 3;
                rgb[i] = (x & 0xFF) as u8;
                rgb[i + 1] = (y & 0xFF) as u8;
                rgb[i + 2] = 128;
            }
        }
        let encoded = encode_motion_jpeg(&rgb, w, h, true, MOTION_DEFAULT_QUALITY).unwrap();
        assert_eq!(encoded.width, 1920);
        assert_eq!(encoded.height, 1080);
        assert!(encoded.jpeg.len() < 400_000);

        let mut dec = JpegDecoder::new(encoded.jpeg.as_slice());
        let decoded = dec.decode().unwrap();
        let info = dec.info().unwrap();
        assert_eq!(info.width, 1920);
        assert_eq!(info.height, 1080);
        assert_eq!(decoded.len(), 1920 * 1080 * 3);
    }

    #[test]
    fn media_mode_roundtrips_u8() {
        for m in [MediaMode::Auto, MediaMode::Exact, MediaMode::Motion] {
            assert_eq!(MediaMode::from_u8(m.as_u8()), Some(m));
        }
        assert_eq!(MediaMode::from_u8(99), None);
    }
}
