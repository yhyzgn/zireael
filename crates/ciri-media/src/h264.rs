use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, QpRange, RateControlMode,
    UsageType,
};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::OpenH264API;

use crate::exact_tiles::{expected_rgb_len, validate_dimensions, ExactError};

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

/// Reusable scratch buffers for zero-allocation RGB24 -> I420 conversion across frames.
#[derive(Default)]
struct I420Scratch {
    cached_dims: (u32, u32, u32, u32),
    x_map: Vec<usize>,
    x_map2: Vec<usize>,
}

/// Fast multi-threaded single-pass RGB24 -> I420 (optionally downsampled to fit `max_edge`)
/// using integer BT.601 math. Splits rows in pairs across CPU cores with zero unsafe code.
fn rgb24_to_i420_into(
    rgb24: &[u8],
    width: u32,
    height: u32,
    max_edge: u32,
    scratch: &mut I420Scratch,
    i420: &mut Vec<u8>,
) -> (u32, u32) {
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
    let src_stride = src_w * 3;
    let uv_w = w / 2;

    // Precompute source x byte offsets (3 bytes per pixel) only when dimensions change.
    let downscaled = w < src_w || h < src_h;
    if scratch.cached_dims != (width, height, ew, eh) {
        scratch.x_map.clear();
        scratch.x_map.extend((0..w).map(|dx| ((dx * src_w) / w).min(src_w - 1) * 3));
        scratch.x_map2.clear();
        scratch
            .x_map2
            .extend((0..w).map(|dx| ((((dx * src_w) / w) + 1).min(src_w - 1)) * 3));
        scratch.cached_dims = (width, height, ew, eh);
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
                    if !downscaled {
                        return (
                            i32::from(row_a[i0]),
                            i32::from(row_a[i0 + 1]),
                            i32::from(row_a[i0 + 2]),
                        );
                    }
                    let i1 = x_map2_ref[dx];
                    let r = (i32::from(row_a[i0])
                        + i32::from(row_a[i1])
                        + i32::from(row_b[i0])
                        + i32::from(row_b[i1])
                        + 2)
                        >> 2;
                    let g = (i32::from(row_a[i0 + 1])
                        + i32::from(row_a[i1 + 1])
                        + i32::from(row_b[i0 + 1])
                        + i32::from(row_b[i1 + 1])
                        + 2)
                        >> 2;
                    let b = (i32::from(row_a[i0 + 2])
                        + i32::from(row_a[i1 + 2])
                        + i32::from(row_b[i0 + 2])
                        + i32::from(row_b[i1 + 2])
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
                    let src_row = &rgb24[sy * src_stride..(sy + 1) * src_stride];
                    let y_row = &mut y_band[local_y * w..(local_y + 1) * w];
                    if !downscaled {
                        // Fast contiguous 1:1 path (auto-vectorizes cleanly with zero index tables).
                        if (local_y & 1) == 0 {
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
                    let src_row2 = &rgb24[sy2 * src_stride..(sy2 + 1) * src_stride];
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

    pub fn encode(
        &mut self,
        rgb24: &[u8],
        width: u32,
        height: u32,
        downsample_4k: bool,
    ) -> Result<EncodedH264Frame, ExactError> {
        validate_dimensions(width, height)?;
        let expected = expected_rgb_len(width, height)?;
        if rgb24.len() != expected {
            return Err(ExactError::InvalidBufferLen {
                expected,
                actual: rgb24.len(),
            });
        }

        let target_max = if downsample_4k { self.max_edge } else { 0 };
        let (ew, eh) = rgb24_to_i420_into(
            rgb24,
            width,
            height,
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
                        for dx in 0..w {
                            let c = i32::from(y_row[dx]) - 16;
                            let d = i32::from(u_row[dx >> 1]) - 128;
                            let e = i32::from(v_row[dx >> 1]) - 128;
                            let c298 = 298 * c;
                            let r = ((c298 + 409 * e + 128) >> 8).clamp(0, 255) as u8;
                            let g = ((c298 - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
                            let b = ((c298 + 516 * d + 128) >> 8).clamp(0, 255) as u8;
                            let o = dx * 4;
                            out_row[o] = b;
                            out_row[o + 1] = g;
                            out_row[o + 2] = r;
                            out_row[o + 3] = 255;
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
}
