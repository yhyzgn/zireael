use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, QpRange, RateControlMode,
    UsageType,
};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::OpenH264API;

use crate::exact_tiles::{expected_rgb_len, validate_dimensions, ExactError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcePixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
    Rgb24,
}

impl SourcePixelFormat {
    #[inline]
    fn bpp(self) -> usize {
        match self {
            Self::Rgb24 => 3,
            Self::Bgrx | Self::Bgra | Self::Rgbx | Self::Rgba => 4,
        }
    }

    #[inline]
    fn rgb_offsets(self) -> (usize, usize, usize) {
        match self {
            Self::Bgrx | Self::Bgra => (2, 1, 0),
            Self::Rgbx | Self::Rgba | Self::Rgb24 => (0, 1, 2),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedH264Frame {
    pub width: u32,
    pub height: u32,
    pub is_keyframe: bool,
    pub annex_b: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedH264Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Reusable scratch buffers for zero-allocation native-pixels -> I420 conversion across frames.
#[derive(Default)]
struct I420Scratch {
    cached_dims: (u32, u32, u32, u32, usize),
    x_map: Vec<usize>,
    x_map2: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct NativeFrameRef<'a> {
    pub pixels: &'a [u8],
    pub format: SourcePixelFormat,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub cursor: Option<(i32, i32)>,
}

/// Composites a crisp 12x18 pointer arrow directly onto I420 Y/U/V planes (~1µs, zero full-frame
/// copy of the captured desktop buffer).
fn draw_arrow_cursor_i420(
    y_plane: &mut [u8],
    u_plane: &mut [u8],
    v_plane: &mut [u8],
    coded_dims: (usize, usize),
    orig_dims: (u32, u32),
    cursor: (i32, i32),
) {
    let (coded_w, coded_h) = coded_dims;
    let (orig_w, orig_h) = orig_dims;
    let (cx, cy) = cursor;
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
    let sx = if orig_w > 0 && coded_w != orig_w as usize {
        ((i64::from(cx) * coded_w as i64) / i64::from(orig_w)) as i32
    } else {
        cx
    };
    let sy = if orig_h > 0 && coded_h != orig_h as usize {
        ((i64::from(cy) * coded_h as i64) / i64::from(orig_h)) as i32
    } else {
        cy
    };
    let w = coded_w as i32;
    let h = coded_h as i32;
    let uv_w = coded_w / 2;
    for (dy, row) in ARROW.iter().enumerate() {
        let py = sy + dy as i32;
        if py < 0 || py >= h {
            continue;
        }
        let y_row_off = (py as usize) * coded_w;
        let uv_row_off = ((py as usize) >> 1) * uv_w;
        for (dx, &px_ch) in row.iter().enumerate() {
            if px_ch == b' ' {
                continue;
            }
            let px = sx + dx as i32;
            if px < 0 || px >= w {
                continue;
            }
            let y_val = if px_ch == b'#' { 16u8 } else { 235u8 };
            let y_idx = y_row_off + px as usize;
            if y_idx < y_plane.len() {
                y_plane[y_idx] = y_val;
            }
            let uv_idx = uv_row_off + ((px as usize) >> 1);
            if uv_idx < u_plane.len() {
                u_plane[uv_idx] = 128;
                v_plane[uv_idx] = 128;
            }
        }
    }
}

/// Fast multi-threaded single-pass native pixels (BGRA/BGRx/RGBA/RGBx/RGB24) -> I420
/// (optionally downsampled to fit `max_edge`) using integer BT.601 math.
/// Eliminates any intermediate RGB24 buffer completely.
fn pixels_to_i420_into(
    frame: NativeFrameRef<'_>,
    max_edge: u32,
    scratch: &mut I420Scratch,
    i420: &mut Vec<u8>,
) -> (u32, u32) {
    let NativeFrameRef {
        pixels: src,
        format,
        width,
        height,
        stride,
        cursor,
    } = frame;
    let long_edge = width.max(height);
    let (ew, eh) = if max_edge > 0 && long_edge > max_edge {
        let num = u64::from(max_edge);
        let den = u64::from(long_edge);
        let tw = ((u64::from(width) * num / den) as u32 & !1).max(2);
        let th = ((u64::from(height) * num / den) as u32 & !1).max(2);
        (tw, th)
    } else {
        ((width & !1).max(2), (height & !1).max(2))
    };
    let w = ew as usize;
    let h = eh as usize;
    let y_len = w * h;
    let uv_len = (w / 2) * (h / 2);
    let needed = y_len + uv_len * 2;
    if i420.len() != needed {
        i420.resize(needed, 0);
    }
    let (y_plane, uv_planes) = i420.split_at_mut(y_len);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_len);

    let src_w = width as usize;
    let src_h = height as usize;
    let bpp = format.bpp();
    let (ro, go, bo) = format.rgb_offsets();
    let src_stride = (stride as usize).max(src_w * bpp);
    let uv_w = w / 2;

    let downscaled = w < src_w || h < src_h;
    if downscaled && scratch.cached_dims != (width, height, ew, eh, bpp) {
        scratch.x_map.clear();
        scratch
            .x_map
            .extend((0..w).map(|dx| ((dx * src_w) / w).min(src_w - 1) * bpp));
        scratch.x_map2.clear();
        scratch
            .x_map2
            .extend((0..w).map(|dx| ((((dx * src_w) / w) + 1).min(src_w - 1)) * bpp));
        scratch.cached_dims = (width, height, ew, eh, bpp);
    }
    let x_map_ref = scratch.x_map.as_slice();
    let x_map2_ref = scratch.x_map2.as_slice();

    let bands = 4usize.min((h / 2).max(1));
    let rows_per_band = ((h / 2).div_ceil(bands)) * 2;

    std::thread::scope(|scope| {
        let mut y_rem = y_plane;
        let mut u_rem = u_plane;
        let mut v_rem = v_plane;
        let mut start_row = 0usize;

        while start_row < h {
            let band_rows = rows_per_band.min(h - start_row);
            let y_chunk_len = band_rows * w;
            let uv_chunk_len = (band_rows / 2) * uv_w;
            let (y_band, y_next) = y_rem.split_at_mut(y_chunk_len);
            let (u_band, u_next) = u_rem.split_at_mut(uv_chunk_len);
            let (v_band, v_next) = v_rem.split_at_mut(uv_chunk_len);
            y_rem = y_next;
            u_rem = u_next;
            v_rem = v_next;

            let row0 = start_row;
            scope.spawn(move || {
                let sample_rgb = |row_a: &[u8], row_b: &[u8], dx: usize| -> (i32, i32, i32) {
                    let i0 = x_map_ref[dx];
                    let i1 = x_map2_ref[dx];
                    let r = (i32::from(row_a[i0 + ro])
                        + i32::from(row_a[i1 + ro])
                        + i32::from(row_b[i0 + ro])
                        + i32::from(row_b[i1 + ro])
                        + 2)
                        >> 2;
                    let g = (i32::from(row_a[i0 + go])
                        + i32::from(row_a[i1 + go])
                        + i32::from(row_b[i0 + go])
                        + i32::from(row_b[i1 + go])
                        + 2)
                        >> 2;
                    let b = (i32::from(row_a[i0 + bo])
                        + i32::from(row_a[i1 + bo])
                        + i32::from(row_b[i0 + bo])
                        + i32::from(row_b[i1 + bo])
                        + 2)
                        >> 2;
                    (r, g, b)
                };

                for local_y in 0..band_rows {
                    let dy = row0 + local_y;
                    let sy = if downscaled {
                        ((dy * src_h) / h).min(src_h - 1)
                    } else {
                        dy
                    };
                    let src_row = &src[sy * src_stride..sy * src_stride + src_w * bpp];
                    let y_row = &mut y_band[local_y * w..(local_y + 1) * w];
                    if !downscaled {
                        // Fast contiguous 1:1 path (zero intermediate RGB24, zero index tables).
                        if bpp == 4 {
                            if (local_y & 1) == 0 {
                                let uv_row = (local_y >> 1) * uv_w;
                                let u_row = &mut u_band[uv_row..uv_row + uv_w];
                                let v_row = &mut v_band[uv_row..uv_row + uv_w];
                                for (pair_idx, px8) in src_row[..w * 4].chunks_exact(8).enumerate()
                                {
                                    let r0 = i32::from(px8[ro]);
                                    let g0 = i32::from(px8[go]);
                                    let b0 = i32::from(px8[bo]);
                                    let dx = pair_idx << 1;
                                    y_row[dx] =
                                        (((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16) as u8;
                                    u_row[pair_idx] =
                                        (((-38 * r0 - 74 * g0 + 112 * b0 + 128) >> 8) + 128) as u8;
                                    v_row[pair_idx] =
                                        (((112 * r0 - 94 * g0 - 18 * b0 + 128) >> 8) + 128) as u8;

                                    let r1 = i32::from(px8[4 + ro]);
                                    let g1 = i32::from(px8[4 + go]);
                                    let b1 = i32::from(px8[4 + bo]);
                                    y_row[dx + 1] =
                                        (((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16) as u8;
                                }
                            } else {
                                for (dx, px4) in src_row[..w * 4].chunks_exact(4).enumerate() {
                                    let r = i32::from(px4[ro]);
                                    let g = i32::from(px4[go]);
                                    let b = i32::from(px4[bo]);
                                    y_row[dx] =
                                        (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                                }
                            }
                        } else if (local_y & 1) == 0 {
                            let uv_row = (local_y >> 1) * uv_w;
                            let u_row = &mut u_band[uv_row..uv_row + uv_w];
                            let v_row = &mut v_band[uv_row..uv_row + uv_w];
                            for (pair_idx, px6) in src_row[..w * 3].chunks_exact(6).enumerate() {
                                let r0 = i32::from(px6[0]);
                                let g0 = i32::from(px6[1]);
                                let b0 = i32::from(px6[2]);
                                let dx = pair_idx << 1;
                                y_row[dx] =
                                    (((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16) as u8;
                                u_row[pair_idx] =
                                    (((-38 * r0 - 74 * g0 + 112 * b0 + 128) >> 8) + 128) as u8;
                                v_row[pair_idx] =
                                    (((112 * r0 - 94 * g0 - 18 * b0 + 128) >> 8) + 128) as u8;

                                let r1 = i32::from(px6[3]);
                                let g1 = i32::from(px6[4]);
                                let b1 = i32::from(px6[5]);
                                y_row[dx + 1] =
                                    (((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16) as u8;
                            }
                        } else {
                            for (dx, px3) in src_row[..w * 3].chunks_exact(3).enumerate() {
                                let r = i32::from(px3[0]);
                                let g = i32::from(px3[1]);
                                let b = i32::from(px3[2]);
                                y_row[dx] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                            }
                        }
                        continue;
                    }
                    let sy2 = (sy + 1).min(src_h - 1);
                    let src_row2 = &src[sy2 * src_stride..sy2 * src_stride + src_w * bpp];
                    if (local_y & 1) == 0 {
                        let uv_row = (local_y >> 1) * uv_w;
                        let u_row = &mut u_band[uv_row..uv_row + uv_w];
                        let v_row = &mut v_band[uv_row..uv_row + uv_w];
                        for dx in (0..w).step_by(2) {
                            let (r0, g0, b0) = sample_rgb(src_row, src_row2, dx);
                            y_row[dx] = (((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16) as u8;
                            let uvi = dx >> 1;
                            u_row[uvi] = (((-38 * r0 - 74 * g0 + 112 * b0 + 128) >> 8) + 128) as u8;
                            v_row[uvi] = (((112 * r0 - 94 * g0 - 18 * b0 + 128) >> 8) + 128) as u8;

                            let (r1, g1, b1) = sample_rgb(src_row, src_row2, dx + 1);
                            y_row[dx + 1] =
                                (((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16) as u8;
                        }
                    } else {
                        for dx in 0..w {
                            let (r, g, b) = sample_rgb(src_row, src_row2, dx);
                            y_row[dx] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                        }
                    }
                }
            });
            start_row += band_rows;
        }
    });
    if let Some(cursor_pos) = cursor {
        let (y_plane, uv_planes) = i420.split_at_mut(y_len);
        let (u_plane, v_plane) = uv_planes.split_at_mut(uv_len);
        draw_arrow_cursor_i420(y_plane, u_plane, v_plane, (w, h), (width, height), cursor_pos);
    }
    (ew, eh)
}

/// Real-time low-latency H.264 encoder (OpenH264 `ScreenContentRealTime`, Low complexity, zero B-frames).
pub struct H264Encoder {
    encoder: Option<Encoder>,
    coded_width: u32,
    coded_height: u32,
    force_idr: bool,
    bitrate_bps: u32,
    max_edge: u32,
    i420_scratch: I420Scratch,
    i420_buf: Vec<u8>,
}

impl Default for H264Encoder {
    fn default() -> Self {
        Self::new(18_000_000, 1600)
    }
}

impl H264Encoder {
    pub fn new(bitrate_bps: u32, max_edge: u32) -> Self {
        Self {
            encoder: None,
            coded_width: 0,
            coded_height: 0,
            force_idr: true,
            bitrate_bps,
            max_edge,
            i420_scratch: I420Scratch::default(),
            i420_buf: Vec::new(),
        }
    }

    pub fn set_max_edge(&mut self, max_edge: u32) {
        let clamped = max_edge.clamp(640, 2560);
        if self.max_edge != clamped {
            self.max_edge = clamped;
            self.bitrate_bps = match clamped {
                0..=1280 => 12_000_000,
                1281..=1600 => 18_000_000,
                1601..=1920 => 28_000_000,
                _ => 36_000_000,
            };
            self.reset();
        }
    }

    pub fn request_keyframe(&mut self) {
        self.force_idr = true;
    }

    pub fn reset(&mut self) {
        self.encoder = None;
        self.coded_width = 0;
        self.coded_height = 0;
        self.force_idr = true;
    }

    fn ensure_encoder(&mut self, width: u32, height: u32) -> Result<(), ExactError> {
        if self.encoder.is_some() && self.coded_width == width && self.coded_height == height {
            return Ok(());
        }
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get().clamp(2, 8) as u16);
        let cfg = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .complexity(Complexity::Low)
            .rate_control_mode(RateControlMode::Quality)
            .bitrate(BitRate::from_bps(self.bitrate_bps))
            .qp(QpRange::new(16, 28))
            .max_frame_rate(FrameRate::from_hz(60.0))
            .skip_frames(false)
            .background_detection(false)
            .adaptive_quantization(false)
            .scene_change_detect(false)
            .num_threads(threads);
        let api = OpenH264API::from_source();
        let enc = Encoder::with_api_config(api, cfg)
            .map_err(|e| ExactError::Zstd(std::io::Error::other(format!("openh264 init: {e}"))))?;
        self.encoder = Some(enc);
        self.coded_width = width;
        self.coded_height = height;
        self.force_idr = true;
        Ok(())
    }

    /// Encodes a native captured pixel buffer (BGRA/BGRx/RGBA/RGBx/RGB24) directly to H.264
    /// in a single zero-intermediate-RGB24 pass, optionally compositing a host cursor in-place.
    pub fn encode_native(
        &mut self,
        frame: NativeFrameRef<'_>,
        downsample_4k: bool,
    ) -> Result<EncodedH264Frame, ExactError> {
        validate_dimensions(frame.width, frame.height)?;
        let bpp = frame.format.bpp();
        let row_bytes = (frame.width as usize).saturating_mul(bpp);
        let st = (frame.stride as usize).max(row_bytes);
        let min_len = if frame.height == 0 {
            0
        } else {
            ((frame.height as usize) - 1)
                .saturating_mul(st)
                .saturating_add(row_bytes)
        };
        if frame.pixels.len() < min_len {
            return Err(ExactError::InvalidBufferLen {
                expected: min_len,
                actual: frame.pixels.len(),
            });
        }

        let target_max = if downsample_4k { self.max_edge } else { 0 };
        let (ew, eh) = pixels_to_i420_into(
            NativeFrameRef {
                stride: st as u32,
                ..frame
            },
            target_max,
            &mut self.i420_scratch,
            &mut self.i420_buf,
        );
        self.ensure_encoder(ew, eh)?;
        let w = ew as usize;
        let h = eh as usize;
        let y_len = w * h;
        let uv_len = (w / 2) * (h / 2);
        let (y_plane, uv_planes) = self.i420_buf.split_at(y_len);
        let (u_plane, v_plane) = uv_planes.split_at(uv_len);
        let yuv = YUVSlices::new((y_plane, u_plane, v_plane), (w, h), (w, w / 2, w / 2));
        let Some(enc) = self.encoder.as_mut() else {
            return Err(ExactError::NoFrameInFlight);
        };
        if self.force_idr {
            enc.force_intra_frame();
            self.force_idr = false;
        }
        let bitstream = enc
            .encode(&yuv)
            .map_err(|e| ExactError::Zstd(std::io::Error::other(format!("openh264 encode: {e}"))))?;
        let is_keyframe = matches!(bitstream.frame_type(), FrameType::IDR | FrameType::I);
        let annex_b = bitstream.to_vec();
        Ok(EncodedH264Frame {
            width: ew,
            height: eh,
            is_keyframe,
            annex_b,
        })
    }

    pub fn encode(
        &mut self,
        rgb24: &[u8],
        width: u32,
        height: u32,
        downsample_4k: bool,
    ) -> Result<EncodedH264Frame, ExactError> {
        let expected = expected_rgb_len(width, height)?;
        if rgb24.len() != expected {
            return Err(ExactError::InvalidBufferLen {
                expected,
                actual: rgb24.len(),
            });
        }
        self.encode_native(
            NativeFrameRef {
                pixels: rgb24,
                format: SourcePixelFormat::Rgb24,
                width,
                height,
                stride: width.saturating_mul(3),
                cursor: None,
            },
            downsample_4k,
        )
    }
}

pub struct H264Decoder {
    decoder: Decoder,
}

impl H264Decoder {
    pub fn new() -> Result<Self, ExactError> {
        let decoder = Decoder::new()
            .map_err(|e| ExactError::Zstd(std::io::Error::other(format!("openh264 dec init: {e}"))))?;
        Ok(Self { decoder })
    }

    /// Decodes an Annex-B H.264 access unit directly into packed BGRA8 (gpui/Vulkan native layout)
    /// using 4-band parallel integer BT.601 conversion (zero intermediate RGBA copy/swap).
    pub fn decode_bgra(&mut self, annex_b: &[u8]) -> Result<Option<DecodedH264Frame>, ExactError> {
        let Some(yuv) = self
            .decoder
            .decode(annex_b)
            .map_err(|e| ExactError::Zstd(std::io::Error::other(format!("openh264 decode: {e}"))))?
        else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        let (ys, us, vs) = yuv.strides();
        let y_buf = yuv.y();
        let u_buf = yuv.u();
        let v_buf = yuv.v();
        let mut bgra = vec![255u8; w * h * 4];
        let bands = 4usize.min(h.max(1));
        let rows_per_band = h.div_ceil(bands);
        let dst_row_bytes = w * 4;

        std::thread::scope(|scope| {
            let mut dst_rem = bgra.as_mut_slice();
            let mut row0 = 0usize;
            while row0 < h {
                let rows = rows_per_band.min(h - row0);
                let (dst_band, next) = dst_rem.split_at_mut(rows * dst_row_bytes);
                dst_rem = next;
                let start_y = row0;
                scope.spawn(move || {
                    for ly in 0..rows {
                        let dy = start_y + ly;
                        let y_row = &y_buf[dy * ys..dy * ys + w];
                        let u_row = &u_buf[(dy >> 1) * us..(dy >> 1) * us + w.div_ceil(2)];
                        let v_row = &v_buf[(dy >> 1) * vs..(dy >> 1) * vs + w.div_ceil(2)];
                        let out_row = &mut dst_band[ly * dst_row_bytes..(ly + 1) * dst_row_bytes];
                        for (dx, px4) in out_row.chunks_exact_mut(4).enumerate() {
                            let c = i32::from(y_row[dx]) - 16;
                            let d = i32::from(u_row[dx >> 1]) - 128;
                            let e = i32::from(v_row[dx >> 1]) - 128;
                            let c298 = 298 * c;
                            px4[0] = ((c298 + 516 * d + 128) >> 8).clamp(0, 255) as u8;
                            px4[1] = ((c298 - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
                            px4[2] = ((c298 + 409 * e + 128) >> 8).clamp(0, 255) as u8;
                            px4[3] = 255;
                        }
                    }
                });
                row0 += rows;
            }
        });

        Ok(Some(DecodedH264Frame {
            width: w as u32,
            height: h as u32,
            bgra,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn h264_encodes_keyframe_and_tiny_pframe_from_4k() {
        let w = 3840u32;
        let h = 2160u32;
        let mut rgb = vec![32u8; (w * h * 3) as usize];
        for y in 0..h as usize {
            let row = y * (w as usize) * 3;
            for x in 0..w as usize {
                if (x / 128 + y / 128) % 2 == 0 {
                    rgb[row + x * 3] = 220;
                    rgb[row + x * 3 + 1] = 230;
                    rgb[row + x * 3 + 2] = 240;
                }
            }
        }
        let mut enc = H264Encoder::default();
        let mut dec = H264Decoder::new().unwrap();

        let t0 = Instant::now();
        let f1 = enc.encode(&rgb, w, h, true).unwrap();
        let t_enc1 = t0.elapsed();
        assert!(f1.is_keyframe);
        assert_eq!((f1.width, f1.height), (1600, 900));
        let d1 = dec.decode_bgra(&f1.annex_b).unwrap().unwrap();
        assert_eq!((d1.width, d1.height), (1600, 900));

        // Modify a small rectangle (window/cursor movement) and verify P-frame is tiny.
        for y in 200..400usize {
            let row = y * (w as usize) * 3;
            for x in 300..600usize {
                rgb[row + x * 3] = 240;
                rgb[row + x * 3 + 1] = 80;
                rgb[row + x * 3 + 2] = 60;
            }
        }
        let t1 = Instant::now();
        let f2 = enc.encode(&rgb, w, h, true).unwrap();
        let t_enc2 = t1.elapsed();
        assert!(!f2.is_keyframe);
        assert!(f2.annex_b.len() < f1.annex_b.len());
        let t2 = Instant::now();
        let d2 = dec.decode_bgra(&f2.annex_b).unwrap().unwrap();
        let t_dec2 = t2.elapsed();
        assert_eq!((d2.width, d2.height), (1600, 900));
        eprintln!(
            "4K->1600x900 H.264: I={}B ({:.1}ms) | P={}B ({:.1}ms enc, {:.1}ms dec)",
            f1.annex_b.len(),
            t_enc1.as_secs_f64() * 1000.0,
            f2.annex_b.len(),
            t_enc2.as_secs_f64() * 1000.0,
            t_dec2.as_secs_f64() * 1000.0,
        );
    }

    #[test]
    fn encode_native_rgba_and_bgrx_with_cursor_overlay() {
        let w = 640u32;
        let h = 360u32;
        let stride = w * 4;
        let rgba = vec![80u8; (stride * h) as usize];
        let mut enc = H264Encoder::default();
        let mut dec = H264Decoder::new().unwrap();

        let f1 = enc
            .encode_native(
                NativeFrameRef {
                    pixels: &rgba,
                    format: SourcePixelFormat::Rgba,
                    width: w,
                    height: h,
                    stride,
                    cursor: Some((100, 100)),
                },
                true,
            )
            .unwrap();
        assert!(f1.is_keyframe);
        let d1 = dec.decode_bgra(&f1.annex_b).unwrap().unwrap();
        assert_eq!((d1.width, d1.height), (w, h));

        let f2 = enc
            .encode_native(
                NativeFrameRef {
                    pixels: &rgba,
                    format: SourcePixelFormat::Bgrx,
                    width: w,
                    height: h,
                    stride,
                    cursor: Some((200, 150)),
                },
                true,
            )
            .unwrap();
        assert!(!f2.is_keyframe);
        let d2 = dec.decode_bgra(&f2.annex_b).unwrap().unwrap();
        assert_eq!((d2.width, d2.height), (w, h));
    }
}
