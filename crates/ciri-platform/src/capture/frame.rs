use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone)]
pub struct LiveFrame {
    pub seq: u64,
    pub captured_at_ms: u64,
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// Native captured pixel buffer (`format` with row stride `stride`).
    /// Passed zero-copy from DXGI/ScreenCaptureKit or single raw memcpy from PipeWire SHM.
    pub pixels: Arc<Vec<u8>>,
    /// Optional host software cursor overlay `(x, y)` composited in-register during encoding
    /// with zero full-frame buffer copy.
    pub cursor: Option<(i32, i32)>,
}

impl LiveFrame {
    /// Lazily materializes a packed RGB24 buffer (with cursor composited if present) for
    /// lossless `Exact` encoding or CLI diagnostics.
    pub fn to_rgb24(&self) -> Result<Vec<u8>, CaptureError> {
        let mut rgb = Vec::new();
        normalize_to_rgb24_into(
            &self.pixels,
            self.format,
            self.width,
            self.height,
            self.stride,
            &mut rgb,
        )?;
        if let Some((cx, cy)) = self.cursor {
            draw_arrow_cursor_rgb24(&mut rgb, self.width, self.height, cx, cy);
        }
        Ok(rgb)
    }
}

/// Composites a crisp 12x18 white-with-black-outline pointer arrow into `rgb24` at `(cx, cy)`.
pub fn draw_arrow_cursor_rgb24(rgb24: &mut [u8], width: u32, height: u32, cx: i32, cy: i32) {
    const ARROW: [&[u8]; 18] = [
        b"#           ",
        b"##          ",
        b"#.#         ",
        b"#..#        ",
        b"#...#       ",
        b"#....#      ",
        b"#.....#     ",
        b"#......#    ",
        b"#.......#   ",
        b"#........#  ",
        b"#.........# ",
        b"#......#####",
        b"#...#..#    ",
        b"#..# #..#   ",
        b"#.#  #..#   ",
        b"##    #..#  ",
        b"#     #..#  ",
        b"       ##   ",
    ];
    let w = width as i32;
    let h = height as i32;
    for (dy, row) in ARROW.iter().enumerate() {
        let py = cy + dy as i32;
        if py < 0 || py >= h {
            continue;
        }
        for (dx, &px_ch) in row.iter().enumerate() {
            if px_ch == b' ' {
                continue;
            }
            let px = cx + dx as i32;
            if px < 0 || px >= w {
                continue;
            }
            let off = ((py as usize) * (width as usize) + (px as usize)) * 3;
            if off + 2 < rgb24.len() {
                let color = if px_ch == b'#' { 16u8 } else { 255u8 };
                rgb24[off] = color;
                rgb24[off + 1] = color;
                rgb24[off + 2] = color;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
    Rgb24,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedFrameReport {
    pub node_id: u32,
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub frames_captured: u32,
    pub elapsed_ms: u128,
    pub approx_fps: u32,
    pub first_frame_bytes: usize,
    pub exact_rgb24_supported: bool,
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("pipewire error: {0}")]
    PipeWire(String),
    #[error("desktop capture error: {0}")]
    Desktop(String),
    #[error("no frames received within timeout")]
    Timeout,
    #[error("unsupported video format")]
    UnsupportedFormat,
    #[error("invalid buffer size: expected >= {expected}, got {actual}")]
    InvalidBufferLen { expected: usize, actual: usize },
}

/// Converts a packed row slice of BGRA/BGRx/RGBA/RGBx into packed RGB24 inside `out`,
/// reusing its capacity across frames.
pub fn normalize_to_rgb24_into(
    src: &[u8],
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: u32,
    out: &mut Vec<u8>,
) -> Result<(), CaptureError> {
    let w = width as usize;
    let h = height as usize;
    let st = stride as usize;
    let src_bpp = match format {
        PixelFormat::Rgb24 => 3,
        PixelFormat::Bgrx | PixelFormat::Bgra | PixelFormat::Rgbx | PixelFormat::Rgba => 4,
    };
    let row_bytes = w.checked_mul(src_bpp).ok_or(CaptureError::InvalidBufferLen {
        expected: usize::MAX,
        actual: src.len(),
    })?;
    if st < row_bytes {
        return Err(CaptureError::InvalidBufferLen {
            expected: row_bytes,
            actual: st,
        });
    }
    let min_src = if h == 0 {
        0
    } else {
        (h - 1)
            .checked_mul(st)
            .and_then(|v| v.checked_add(row_bytes))
            .ok_or(CaptureError::InvalidBufferLen {
                expected: usize::MAX,
                actual: src.len(),
            })?
    };
    if src.len() < min_src {
        return Err(CaptureError::InvalidBufferLen {
            expected: min_src,
            actual: src.len(),
        });
    }

    let needed = w
        .checked_mul(h)
        .and_then(|p| p.checked_mul(3))
        .ok_or(CaptureError::InvalidBufferLen {
            expected: usize::MAX,
            actual: src.len(),
        })?;
    out.resize(needed, 0);
    if h == 0 || w == 0 {
        return Ok(());
    }
    let dst_row_bytes = w * 3;
    let bands = if h >= 256 { 4usize } else { 1usize };
    let rows_per_band = h.div_ceil(bands);

    std::thread::scope(|scope| {
        let mut dst_rem = out.as_mut_slice();
        let mut row0 = 0usize;
        while row0 < h {
            let rows = rows_per_band.min(h - row0);
            let (dst_band, next) = dst_rem.split_at_mut(rows * dst_row_bytes);
            dst_rem = next;
            let start_y = row0;
            scope.spawn(move || {
                for ly in 0..rows {
                    let y = start_y + ly;
                    let s_row = &src[y * st..y * st + row_bytes];
                    let d_row = &mut dst_band[ly * dst_row_bytes..(ly + 1) * dst_row_bytes];
                    match format {
                        PixelFormat::Rgb24 => d_row.copy_from_slice(s_row),
                        PixelFormat::Bgrx | PixelFormat::Bgra => {
                            for (s, d) in s_row.chunks_exact(4).zip(d_row.chunks_exact_mut(3)) {
                                d[0] = s[2];
                                d[1] = s[1];
                                d[2] = s[0];
                            }
                        }
                        PixelFormat::Rgbx | PixelFormat::Rgba => {
                            for (s, d) in s_row.chunks_exact(4).zip(d_row.chunks_exact_mut(3)) {
                                d[0] = s[0];
                                d[1] = s[1];
                                d[2] = s[2];
                            }
                        }
                    }
                }
            });
            row0 += rows;
        }
    });
    Ok(())
}

/// Converts a packed row slice of BGRA/BGRx/RGBA/RGBx into a newly allocated packed RGB24 Vec.
pub fn normalize_to_rgb24(
    src: &[u8],
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: u32,
) -> Result<Vec<u8>, CaptureError> {
    let mut out = Vec::new();
    normalize_to_rgb24_into(src, format, width, height, stride, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_strided_bgrx_to_exact_rgb24() {
        // 2x2 BGRx with stride=12 (4 padding bytes per row).
        let src = [
            30, 20, 10, 255, 60, 50, 40, 255, 0xEE, 0xEE, 0xEE, 0xEE, // row 0
            90, 80, 70, 255, 120, 110, 100, 255, 0xEE, 0xEE, 0xEE, 0xEE, // row 1
        ];
        let rgb = normalize_to_rgb24(&src, PixelFormat::Bgrx, 2, 2, 12).unwrap();
        assert_eq!(rgb, vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]);
    }

    #[test]
    fn rejects_truncated_buffer() {
        assert!(normalize_to_rgb24(&[0u8; 7], PixelFormat::Bgrx, 2, 1, 8).is_err());
    }
}
