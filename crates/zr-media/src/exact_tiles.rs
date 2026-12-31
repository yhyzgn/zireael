use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use thiserror::Error;

pub const TILE_SIZE: u32 = 64;
pub const MAX_EDGE: u32 = 3840;
pub const MAX_PIXELS: usize = 3840 * 2160;
pub const BYTES_PER_PIXEL: usize = 3; // Packed RGB24, opaque sRGB 8-bit.
pub const MAX_RGB_BYTES: usize = MAX_PIXELS * BYTES_PER_PIXEL;
pub const ZSTD_LEVEL: i32 = 1;

#[derive(Debug, Error)]
pub enum ExactError {
    #[error("frame dimensions {width}x{height} exceed v1 exact limit")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("rgb buffer size mismatch: expected {expected}, got {actual}")]
    InvalidBufferLen { expected: usize, actual: usize },
    #[error("epoch mismatch: expected {expected}, got {actual}")]
    EpochMismatch { expected: u64, actual: u64 },
    #[error("base sequence mismatch: expected {expected}, got {actual}")]
    BaseSeqMismatch { expected: u64, actual: u64 },
    #[error("tile index {index} out of bounds or duplicated")]
    InvalidTileIndex { index: u32 },
    #[error("tile rect out of frame bounds: {0:?}")]
    TileOutOfBounds(TileRect),
    #[error("decoded tile length mismatch: expected {expected}, got {actual}")]
    DecodedLenMismatch { expected: usize, actual: usize },
    #[error("tile count mismatch: expected {expected}, got {actual}")]
    TileCountMismatch { expected: u32, actual: u32 },
    #[error("frame digest mismatch")]
    DigestMismatch,
    #[error("no frame in flight")]
    NoFrameInFlight,
    #[error("zstd error: {0}")]
    Zstd(#[from] std::io::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl TileRect {
    pub fn byte_len(&self) -> Result<usize, ExactError> {
        let px = (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or(ExactError::InvalidDimensions {
                width: self.width,
                height: self.height,
            })?;
        px.checked_mul(BYTES_PER_PIXEL)
            .ok_or(ExactError::InvalidDimensions {
                width: self.width,
                height: self.height,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileEncoding {
    Raw,
    Zstd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameBegin {
    pub epoch: u64,
    pub seq: u64,
    pub base_seq: Option<u64>,
    pub display_id: String,
    pub width: u32,
    pub height: u32,
    pub tile_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileBatch {
    pub index: u32,
    pub rect: TileRect,
    pub encoding: TileEncoding,
    pub decoded_len: usize,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameEnd {
    pub epoch: u64,
    pub seq: u64,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExactPacket {
    Begin(FrameBegin),
    Tile(TileBatch),
    End(FrameEnd),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExactFrame {
    pub epoch: u64,
    pub seq: u64,
    pub display_id: String,
    pub width: u32,
    pub height: u32,
    pub rgb24: Vec<u8>,
}

/// Computes a per-tile SHA-256 bound to the tile's index and coordinates so sparse updates
/// can update the whole-frame digest in O(dirty_tiles) via XOR without hashing all 24.8 MB.
fn tile_hash(index: u32, rect: TileRect, rgb24: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(index.to_le_bytes());
    hasher.update(rect.x.to_le_bytes());
    hasher.update(rect.y.to_le_bytes());
    hasher.update(rect.width.to_le_bytes());
    hasher.update(rect.height.to_le_bytes());
    hasher.update(rgb24);
    hasher.finalize().into()
}

fn xor_into(acc: &mut [u8; 32], item: &[u8; 32]) {
    for (a, b) in acc.iter_mut().zip(item.iter()) {
        *a ^= *b;
    }
}

pub fn frame_tile_digest(width: u32, height: u32, rgb24: &[u8]) -> [u8; 32] {
    let mut acc = [0u8; 32];
    let mut scratch = Vec::new();
    for (idx, rect) in tile_rects(width, height).into_iter().enumerate() {
        copy_tile_out(rgb24, width, rect, &mut scratch);
        xor_into(&mut acc, &tile_hash(idx as u32, rect, &scratch));
    }
    acc
}

impl ExactFrame {
    pub fn validate(&self) -> Result<(), ExactError> {
        validate_dimensions(self.width, self.height)?;
        let expected = expected_rgb_len(self.width, self.height)?;
        if self.rgb24.len() != expected {
            return Err(ExactError::InvalidBufferLen {
                expected,
                actual: self.rgb24.len(),
            });
        }
        Ok(())
    }

    pub fn digest(&self) -> [u8; 32] {
        frame_tile_digest(self.width, self.height, &self.rgb24)
    }
}

pub fn validate_dimensions(width: u32, height: u32) -> Result<(), ExactError> {
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE {
        return Err(ExactError::InvalidDimensions { width, height });
    }
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ExactError::InvalidDimensions { width, height })?;
    if pixels > MAX_PIXELS {
        return Err(ExactError::InvalidDimensions { width, height });
    }
    Ok(())
}

pub fn expected_rgb_len(width: u32, height: u32) -> Result<usize, ExactError> {
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ExactError::InvalidDimensions { width, height })?;
    let bytes = pixels
        .checked_mul(BYTES_PER_PIXEL)
        .ok_or(ExactError::InvalidDimensions { width, height })?;
    if bytes > MAX_RGB_BYTES {
        return Err(ExactError::InvalidDimensions { width, height });
    }
    Ok(bytes)
}

fn tile_rects(width: u32, height: u32) -> Vec<TileRect> {
    let mut rects = Vec::new();
    let mut y = 0;
    while y < height {
        let h = TILE_SIZE.min(height - y);
        let mut x = 0;
        while x < width {
            let w = TILE_SIZE.min(width - x);
            rects.push(TileRect {
                x,
                y,
                width: w,
                height: h,
            });
            x += TILE_SIZE;
        }
        y += TILE_SIZE;
    }
    rects
}

fn copy_tile_out(frame: &[u8], frame_width: u32, rect: TileRect, dst: &mut Vec<u8>) {
    let row_bytes = rect.width as usize * BYTES_PER_PIXEL;
    let stride = frame_width as usize * BYTES_PER_PIXEL;
    dst.clear();
    dst.reserve(row_bytes * rect.height as usize);
    for dy in 0..rect.height as usize {
        let start = (rect.y as usize + dy) * stride + rect.x as usize * BYTES_PER_PIXEL;
        dst.extend_from_slice(&frame[start..start + row_bytes]);
    }
}

fn tile_differs(a: &[u8], b: &[u8], frame_width: u32, rect: TileRect) -> bool {
    let row_bytes = rect.width as usize * BYTES_PER_PIXEL;
    let stride = frame_width as usize * BYTES_PER_PIXEL;
    for dy in 0..rect.height as usize {
        let start = (rect.y as usize + dy) * stride + rect.x as usize * BYTES_PER_PIXEL;
        if a[start..start + row_bytes] != b[start..start + row_bytes] {
            return true;
        }
    }
    false
}

fn copy_tile_in(dst: &mut [u8], frame_width: u32, rect: TileRect, src: &[u8]) {
    let row_bytes = rect.width as usize * BYTES_PER_PIXEL;
    let stride = frame_width as usize * BYTES_PER_PIXEL;
    for dy in 0..rect.height as usize {
        let d_start = (rect.y as usize + dy) * stride + rect.x as usize * BYTES_PER_PIXEL;
        let s_start = dy * row_bytes;
        dst[d_start..d_start + row_bytes].copy_from_slice(&src[s_start..s_start + row_bytes]);
    }
}

struct PendingDelta {
    epoch: u64,
    seq: u64,
    digest: [u8; 32],
    full_frame: Option<ExactFrame>,
    patches: Vec<(TileRect, Vec<u8>)>,
}

pub struct ExactTileEncoder {
    acked: Option<ExactFrame>,
    acked_digest: Option<[u8; 32]>,
    pending: Option<PendingDelta>,
    scratch: Vec<u8>,
}

impl Default for ExactTileEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExactTileEncoder {
    pub fn new() -> Self {
        Self {
            acked: None,
            acked_digest: None,
            pending: None,
            scratch: Vec::new(),
        }
    }

    pub fn encode(&mut self, frame: &ExactFrame) -> Result<Vec<ExactPacket>, ExactError> {
        frame.validate()?;
        let base_matches = self.acked.as_ref().is_some_and(|b| {
            b.epoch == frame.epoch
                && b.width == frame.width
                && b.height == frame.height
                && b.display_id == frame.display_id
        });
        let base_seq = if base_matches {
            self.acked.as_ref().map(|b| b.seq)
        } else {
            None
        };

        let mut digest = if base_matches {
            self.acked_digest.unwrap_or([0u8; 32])
        } else {
            [0u8; 32]
        };
        let mut old_tile_buf = Vec::new();
        let mut patches = Vec::new();

        let rects = tile_rects(frame.width, frame.height);
        let dirty_rects: Vec<(usize, TileRect)> = rects
            .into_iter()
            .enumerate()
            .filter(|(_, rect)| match (&self.acked, base_matches) {
                (Some(base), true) => tile_differs(&base.rgb24, &frame.rgb24, frame.width, *rect),
                _ => true,
            })
            .collect();

        let base_ref = if base_matches { self.acked.as_ref() } else { None };
        let mut tiles = Vec::with_capacity(dirty_rects.len());

        if dirty_rects.len() >= 32 {
            let max_workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .clamp(1, 8);
            let chunk_size = dirty_rects.len().div_ceil(max_workers);
            let frame_width = frame.width;
            let frame_rgb = &frame.rgb24;
            let results: Vec<Result<(Vec<ExactPacket>, Vec<(TileRect, Vec<u8>)>, [u8; 32]), ExactError>> =
                std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    for chunk in dirty_rects.chunks(chunk_size) {
                        handles.push(scope.spawn(move || {
                            let mut local_digest = [0u8; 32];
                            let mut local_tiles = Vec::with_capacity(chunk.len());
                            let mut local_patches = Vec::with_capacity(if base_ref.is_some() { chunk.len() } else { 0 });
                            let mut scratch = Vec::new();
                            let mut old_buf = Vec::new();
                            for &(idx, rect) in chunk {
                                copy_tile_out(frame_rgb, frame_width, rect, &mut scratch);
                                if let Some(base) = base_ref {
                                    copy_tile_out(&base.rgb24, base.width, rect, &mut old_buf);
                                    xor_into(&mut local_digest, &tile_hash(idx as u32, rect, &old_buf));
                                    local_patches.push((rect, scratch.clone()));
                                }
                                xor_into(&mut local_digest, &tile_hash(idx as u32, rect, &scratch));
                                let decoded_len = scratch.len();
                                let compressed = zstd::bulk::compress(&scratch, ZSTD_LEVEL)?;
                                let (encoding, bytes) = if compressed.len() < decoded_len {
                                    (TileEncoding::Zstd, compressed)
                                } else {
                                    (TileEncoding::Raw, scratch.clone())
                                };
                                local_tiles.push(ExactPacket::Tile(TileBatch {
                                    index: idx as u32,
                                    rect,
                                    encoding,
                                    decoded_len,
                                    bytes,
                                }));
                            }
                            Ok((local_tiles, local_patches, local_digest))
                        }));
                    }
                    handles
                        .into_iter()
                        .map(|h| match h.join() {
                            Ok(r) => r,
                            Err(_) => Err(ExactError::DigestMismatch),
                        })
                        .collect()
                });
            for res in results {
                let (lt, lp, ld) = res?;
                tiles.extend(lt);
                patches.extend(lp);
                xor_into(&mut digest, &ld);
            }
        } else {
            for (idx, rect) in dirty_rects {
                copy_tile_out(&frame.rgb24, frame.width, rect, &mut self.scratch);
                if let Some(base) = base_ref {
                    copy_tile_out(&base.rgb24, base.width, rect, &mut old_tile_buf);
                    xor_into(&mut digest, &tile_hash(idx as u32, rect, &old_tile_buf));
                    patches.push((rect, self.scratch.clone()));
                }
                xor_into(&mut digest, &tile_hash(idx as u32, rect, &self.scratch));

                let decoded_len = self.scratch.len();
                let compressed = zstd::bulk::compress(&self.scratch, ZSTD_LEVEL)?;
                let (encoding, bytes) = if compressed.len() < decoded_len {
                    (TileEncoding::Zstd, compressed)
                } else {
                    (TileEncoding::Raw, self.scratch.clone())
                };
                tiles.push(ExactPacket::Tile(TileBatch {
                    index: idx as u32,
                    rect,
                    encoding,
                    decoded_len,
                    bytes,
                }));
            }
        }

        let mut packets = Vec::with_capacity(tiles.len() + 2);
        packets.push(ExactPacket::Begin(FrameBegin {
            epoch: frame.epoch,
            seq: frame.seq,
            base_seq,
            display_id: frame.display_id.clone(),
            width: frame.width,
            height: frame.height,
            tile_count: tiles.len() as u32,
        }));
        packets.extend(tiles);
        packets.push(ExactPacket::End(FrameEnd {
            epoch: frame.epoch,
            seq: frame.seq,
            sha256: digest,
        }));
        if base_matches {
            if patches.is_empty() {
                if let Some(ref mut acked) = self.acked {
                    acked.seq = frame.seq;
                }
                self.pending = None;
            } else {
                self.pending = Some(PendingDelta {
                    epoch: frame.epoch,
                    seq: frame.seq,
                    digest,
                    full_frame: None,
                    patches,
                });
            }
        } else {
            self.pending = Some(PendingDelta {
                epoch: frame.epoch,
                seq: frame.seq,
                digest,
                full_frame: Some(frame.clone()),
                patches: Vec::new(),
            });
        }
        Ok(packets)
    }

    pub fn ack_seq(&mut self, epoch: u64, seq: u64) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.epoch == epoch && p.seq == seq)
        {
            if let Some(pending) = self.pending.take() {
                if let Some(full) = pending.full_frame {
                    self.acked = Some(full);
                    self.acked_digest = Some(pending.digest);
                } else if let Some(ref mut acked) = self.acked {
                    for (rect, bytes) in pending.patches {
                        copy_tile_in(&mut acked.rgb24, acked.width, rect, &bytes);
                    }
                    acked.seq = seq;
                    self.acked_digest = Some(pending.digest);
                }
                return true;
            }
        }
        self.acked
            .as_ref()
            .is_some_and(|a| a.epoch == epoch && a.seq == seq)
    }

    pub fn reset_baseline(&mut self) {
        self.acked = None;
        self.acked_digest = None;
        self.pending = None;
    }

    /// Counts changed 64x64 tiles against the acknowledged baseline, returning `None` when
    /// no matching baseline exists (so caller knows a full/motion frame is needed).
    /// Stops counting early once `stop_after` is reached so dual-mode switching is < 0.5 ms.
    pub fn count_dirty_tiles_capped(
        &self,
        epoch: u64,
        display_id: &str,
        width: u32,
        height: u32,
        rgb24: &[u8],
        stop_after: usize,
    ) -> Option<usize> {
        let base = self.acked.as_ref()?;
        if base.epoch != epoch
            || base.width != width
            || base.height != height
            || base.display_id != display_id
        {
            return None;
        }
        let mut dirty = 0usize;
        for rect in tile_rects(width, height) {
            if tile_differs(&base.rgb24, rgb24, width, rect) {
                dirty += 1;
                if dirty >= stop_after {
                    return Some(dirty);
                }
            }
        }
        Some(dirty)
    }
}

struct InFlight {
    begin: FrameBegin,
    full_buffer: Option<Vec<u8>>,
    undo: Vec<(TileRect, Vec<u8>)>,
    running_digest: [u8; 32],
    received: BTreeSet<u32>,
}

pub struct ExactTileDecoder {
    front: Option<ExactFrame>,
    front_digest: [u8; 32],
    last_dirty_rects: Vec<TileRect>,
    in_flight: Option<InFlight>,
}

impl Default for ExactTileDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExactTileDecoder {
    pub fn new() -> Self {
        Self {
            front: None,
            front_digest: [0u8; 32],
            last_dirty_rects: Vec::new(),
            in_flight: None,
        }
    }

    pub fn front(&self) -> Option<&ExactFrame> {
        self.front.as_ref()
    }

    pub fn last_dirty_rects(&self) -> &[TileRect] {
        &self.last_dirty_rects
    }

    fn rollback_in_flight(&mut self) {
        if let Some(flight) = self.in_flight.take() {
            if flight.full_buffer.is_none() {
                if let Some(front) = self.front.as_mut() {
                    for (rect, saved) in flight.undo.into_iter().rev() {
                        copy_tile_in(&mut front.rgb24, front.width, rect, &saved);
                    }
                }
            }
        }
    }

    pub fn apply(&mut self, packet: ExactPacket) -> Result<Option<&ExactFrame>, ExactError> {
        match packet {
            ExactPacket::Begin(begin) => {
                self.rollback_in_flight();
                validate_dimensions(begin.width, begin.height)?;
                let expected = expected_rgb_len(begin.width, begin.height)?;
                let (full_buffer, running_digest) = match begin.base_seq {
                    None => (Some(vec![0u8; expected]), [0u8; 32]),
                    Some(base_seq) => {
                        let Some(front) = &self.front else {
                            return Err(ExactError::BaseSeqMismatch {
                                expected: 0,
                                actual: base_seq,
                            });
                        };
                        if front.epoch != begin.epoch {
                            return Err(ExactError::EpochMismatch {
                                expected: front.epoch,
                                actual: begin.epoch,
                            });
                        }
                        if front.seq != base_seq {
                            return Err(ExactError::BaseSeqMismatch {
                                expected: front.seq,
                                actual: base_seq,
                            });
                        }
                        if front.width != begin.width || front.height != begin.height {
                            return Err(ExactError::InvalidDimensions {
                                width: begin.width,
                                height: begin.height,
                            });
                        }
                        (None, self.front_digest)
                    }
                };
                self.in_flight = Some(InFlight {
                    begin,
                    full_buffer,
                    undo: Vec::new(),
                    running_digest,
                    received: BTreeSet::new(),
                });
                Ok(None)
            }
            ExactPacket::Tile(tile) => {
                let (duplicate, out_of_bounds, bad_len, width, expected_len) = {
                    let Some(flight) = self.in_flight.as_ref() else {
                        return Err(ExactError::NoFrameInFlight);
                    };
                    let max_x = tile.rect.x.checked_add(tile.rect.width);
                    let max_y = tile.rect.y.checked_add(tile.rect.height);
                    let oob = tile.rect.width == 0
                        || tile.rect.height == 0
                        || max_x.is_none_or(|x| x > flight.begin.width)
                        || max_y.is_none_or(|y| y > flight.begin.height);
                    let elen = tile.rect.byte_len()?;
                    (
                        flight.received.contains(&tile.index),
                        oob,
                        tile.decoded_len != elen,
                        flight.begin.width,
                        elen,
                    )
                };
                if duplicate {
                    self.rollback_in_flight();
                    return Err(ExactError::InvalidTileIndex { index: tile.index });
                }
                if out_of_bounds {
                    self.rollback_in_flight();
                    return Err(ExactError::TileOutOfBounds(tile.rect));
                }
                if bad_len {
                    self.rollback_in_flight();
                    return Err(ExactError::DecodedLenMismatch {
                        expected: expected_len,
                        actual: tile.decoded_len,
                    });
                }
                let decoded = match tile.encoding {
                    TileEncoding::Raw => tile.bytes,
                    TileEncoding::Zstd => match zstd::bulk::decompress(&tile.bytes, expected_len) {
                        Ok(d) => d,
                        Err(e) => {
                            self.rollback_in_flight();
                            return Err(e.into());
                        }
                    },
                };
                if decoded.len() != expected_len {
                    self.rollback_in_flight();
                    return Err(ExactError::DecodedLenMismatch {
                        expected: expected_len,
                        actual: decoded.len(),
                    });
                }

                let Some(flight) = self.in_flight.as_mut() else {
                    return Err(ExactError::NoFrameInFlight);
                };
                if let Some(ref mut full_buf) = flight.full_buffer {
                    copy_tile_in(full_buf, width, tile.rect, &decoded);
                } else {
                    let Some(front) = self.front.as_mut() else {
                        self.rollback_in_flight();
                        return Err(ExactError::NoFrameInFlight);
                    };
                    let mut saved = Vec::new();
                    copy_tile_out(&front.rgb24, width, tile.rect, &mut saved);
                    xor_into(
                        &mut flight.running_digest,
                        &tile_hash(tile.index, tile.rect, &saved),
                    );
                    flight.undo.push((tile.rect, saved));
                    copy_tile_in(&mut front.rgb24, width, tile.rect, &decoded);
                }
                xor_into(
                    &mut flight.running_digest,
                    &tile_hash(tile.index, tile.rect, &decoded),
                );
                flight.received.insert(tile.index);
                Ok(None)
            }
            ExactPacket::End(end) => {
                let Some(flight) = self.in_flight.as_ref() else {
                    return Err(ExactError::NoFrameInFlight);
                };
                if flight.begin.epoch != end.epoch {
                    let expected = flight.begin.epoch;
                    self.rollback_in_flight();
                    return Err(ExactError::EpochMismatch {
                        expected,
                        actual: end.epoch,
                    });
                }
                if flight.begin.seq != end.seq {
                    let expected = flight.begin.seq;
                    self.rollback_in_flight();
                    return Err(ExactError::BaseSeqMismatch {
                        expected,
                        actual: end.seq,
                    });
                }
                if flight.received.len() as u32 != flight.begin.tile_count {
                    let expected = flight.begin.tile_count;
                    let actual = flight.received.len() as u32;
                    self.rollback_in_flight();
                    return Err(ExactError::TileCountMismatch { expected, actual });
                }
                if flight.running_digest != end.sha256 {
                    self.rollback_in_flight();
                    return Err(ExactError::DigestMismatch);
                }

                let Some(flight) = self.in_flight.take() else {
                    return Err(ExactError::NoFrameInFlight);
                };
                self.front_digest = flight.running_digest;
                if let Some(rgb24) = flight.full_buffer {
                    self.last_dirty_rects.clear();
                    self.front = Some(ExactFrame {
                        epoch: flight.begin.epoch,
                        seq: flight.begin.seq,
                        display_id: flight.begin.display_id,
                        width: flight.begin.width,
                        height: flight.begin.height,
                        rgb24,
                    });
                } else if let Some(front) = self.front.as_mut() {
                    self.last_dirty_rects = flight.undo.into_iter().map(|(r, _)| r).collect();
                    front.epoch = flight.begin.epoch;
                    front.seq = flight.begin.seq;
                    front.display_id = flight.begin.display_id;
                }
                Ok(self.front.as_ref())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern_frame(epoch: u64, seq: u64, width: u32, height: u32, shift: u8) -> ExactFrame {
        let mut rgb24 = Vec::with_capacity(width as usize * height as usize * 3);
        for y in 0..height {
            for x in 0..width {
                let r = (x as u8).wrapping_add(shift);
                let g = (y as u8).wrapping_add(shift);
                let b = ((x ^ y) as u8).wrapping_add(shift);
                rgb24.extend_from_slice(&[r, g, b]);
            }
        }
        ExactFrame {
            epoch,
            seq,
            display_id: "DP-1".into(),
            width,
            height,
            rgb24,
        }
    }

    #[test]
    fn full_and_sparse_updates_reconstruct_bit_exact_on_odd_dimensions() {
        let mut enc = ExactTileEncoder::new();
        let mut dec = ExactTileDecoder::new();

        // Odd size exercises clipped edge tiles (not multiple of 64).
        let f1 = pattern_frame(1, 1, 197, 131, 0);
        for pkt in enc.encode(&f1).unwrap() {
            let _ = dec.apply(pkt).unwrap();
        }
        assert_eq!(dec.front().unwrap(), &f1);
        assert!(enc.ack_seq(1, 1));

        // Modify a single pixel: only 1 tile should be transmitted.
        let mut f2 = f1.clone();
        f2.seq = 2;
        f2.rgb24[3 * (10 * 197 + 70)] ^= 0xFF;
        let pkts = enc.encode(&f2).unwrap();
        let tile_count = pkts
            .iter()
            .filter(|p| matches!(p, ExactPacket::Tile(_)))
            .count();
        assert_eq!(tile_count, 1);
        for pkt in pkts {
            let _ = dec.apply(pkt).unwrap();
        }
        assert_eq!(dec.front().unwrap(), &f2);
    }

    #[test]
    fn corrupted_tile_leaves_front_buffer_untouched() {
        let mut enc = ExactTileEncoder::new();
        let mut dec = ExactTileDecoder::new();
        let f1 = pattern_frame(1, 1, 128, 128, 0);
        for pkt in enc.encode(&f1).unwrap() {
            let _ = dec.apply(pkt).unwrap();
        }
        enc.ack_seq(1, 1);

        let mut f2 = f1.clone();
        f2.seq = 2;
        f2.rgb24[0] = f2.rgb24[0].wrapping_add(1);
        let mut pkts = enc.encode(&f2).unwrap();
        if let Some(ExactPacket::End(end)) = pkts.last_mut() {
            end.sha256[0] ^= 0xAA;
        }
        let mut last_err = None;
        for pkt in pkts {
            if let Err(err) = dec.apply(pkt) {
                last_err = Some(err);
            }
        }
        assert!(matches!(last_err, Some(ExactError::DigestMismatch)));
        assert_eq!(dec.front().unwrap(), &f1);
    }

    #[test]
    fn incompressible_noise_falls_back_to_raw_encoding() {
        let mut state: u32 = 0x1234_5678;
        let width = 64;
        let height = 64;
        let mut rgb24 = vec![0u8; (width * height * 3) as usize];
        for b in &mut rgb24 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *b = (state & 0xFF) as u8;
        }
        let frame = ExactFrame {
            epoch: 1,
            seq: 1,
            display_id: "DP-1".into(),
            width,
            height,
            rgb24,
        };
        let mut enc = ExactTileEncoder::new();
        let pkts = enc.encode(&frame).unwrap();
        let Some(ExactPacket::Tile(tile)) = pkts.get(1) else {
            panic!("expected tile packet");
        };
        assert_eq!(tile.encoding, TileEncoding::Raw);
        assert_eq!(tile.bytes.len(), tile.decoded_len);
    }

    #[test]
    fn oversized_dimensions_are_rejected() {
        assert!(validate_dimensions(4096, 2160).is_err());
        assert!(validate_dimensions(0, 100).is_err());
        assert!(validate_dimensions(3840, 2160).is_ok());
    }

    #[test]
    fn abandoned_sparse_frame_rolls_back_front_buffer_atomically() {
        let mut enc = ExactTileEncoder::new();
        let mut dec = ExactTileDecoder::new();
        let f1 = pattern_frame(1, 1, 128, 128, 0);
        for pkt in enc.encode(&f1).unwrap() {
            let _ = dec.apply(pkt).unwrap();
        }
        enc.ack_seq(1, 1);

        let mut f2 = f1.clone();
        f2.seq = 2;
        f2.rgb24[0] ^= 0x55;
        let pkts = enc.encode(&f2).unwrap();
        // Apply Begin and Tile only, omitting End, then start a new full frame with bad dims.
        let _ = dec.apply(pkts[0].clone()).unwrap();
        let _ = dec.apply(pkts[1].clone()).unwrap();
        let abort = dec.apply(ExactPacket::Begin(FrameBegin {
            epoch: 1,
            seq: 3,
            base_seq: None,
            display_id: "DP-1".into(),
            width: 0,
            height: 0,
            tile_count: 0,
        }));
        assert!(abort.is_err());
        assert_eq!(dec.front().unwrap(), &f1);
    }

    #[test]
    fn incremental_digest_matches_full_recompute_across_sparse_static_and_stale_ack() {
        let mut enc = ExactTileEncoder::new();
        let mut dec = ExactTileDecoder::new();

        // Full frame (odd dimensions exercise edge tiles).
        let f1 = pattern_frame(1, 1, 197, 131, 0);
        let pkts1 = enc.encode(&f1).unwrap();
        let Some(ExactPacket::End(end1)) = pkts1.last() else {
            panic!("missing end packet");
        };
        assert_eq!(end1.sha256, f1.digest());
        for pkt in pkts1 {
            let _ = dec.apply(pkt).unwrap();
        }
        assert!(enc.ack_seq(1, 1));

        // Multi-tile sparse update + verify stale ack does not drop pending frame.
        let mut f2 = f1.clone();
        f2.seq = 2;
        f2.rgb24[0] ^= 0x33;
        f2.rgb24[3 * (100 * 197 + 150)] ^= 0x77;
        let pkts2 = enc.encode(&f2).unwrap();
        let Some(ExactPacket::End(end2)) = pkts2.last() else {
            panic!("missing end packet");
        };
        assert_eq!(end2.sha256, f2.digest());
        for pkt in pkts2 {
            let _ = dec.apply(pkt).unwrap();
        }
        assert!(!enc.ack_seq(1, 999));
        assert!(enc.ack_seq(1, 2));
        assert_eq!(dec.front().unwrap(), &f2);

        // Static frame (0 dirty tiles) keeps exact digest and advances seq.
        let mut f3 = f2.clone();
        f3.seq = 3;
        let pkts3 = enc.encode(&f3).unwrap();
        let tile_count = pkts3
            .iter()
            .filter(|p| matches!(p, ExactPacket::Tile(_)))
            .count();
        assert_eq!(tile_count, 0);
        let Some(ExactPacket::End(end3)) = pkts3.last() else {
            panic!("missing end packet");
        };
        assert_eq!(end3.sha256, f3.digest());
        for pkt in pkts3 {
            let _ = dec.apply(pkt).unwrap();
        }
        assert!(enc.ack_seq(1, 3));
        assert_eq!(dec.front().unwrap(), &f3);

        // Reset baseline & new epoch produces matching full digest.
        enc.reset_baseline();
        let f4 = pattern_frame(2, 4, 197, 131, 9);
        let pkts4 = enc.encode(&f4).unwrap();
        let Some(ExactPacket::End(end4)) = pkts4.last() else {
            panic!("missing end packet");
        };
        assert_eq!(end4.sha256, f4.digest());
        for pkt in pkts4 {
            let _ = dec.apply(pkt).unwrap();
        }
        assert_eq!(dec.front().unwrap(), &f4);
    }

    #[test]
    fn decoder_tracks_dirty_rects_for_sparse_frames_and_clears_on_full() {
        let mut enc = ExactTileEncoder::new();
        let mut dec = ExactTileDecoder::new();

        let f1 = pattern_frame(1, 1, 197, 131, 0);
        for pkt in enc.encode(&f1).unwrap() {
            let _ = dec.apply(pkt).unwrap();
        }
        assert!(dec.last_dirty_rects().is_empty());
        assert!(enc.ack_seq(1, 1));

        let mut f2 = f1.clone();
        f2.seq = 2;
        f2.rgb24[3 * (5 * 197 + 5)] ^= 0x11;
        f2.rgb24[3 * (100 * 197 + 150)] ^= 0x22;
        for pkt in enc.encode(&f2).unwrap() {
            let _ = dec.apply(pkt).unwrap();
        }
        let dirty = dec.last_dirty_rects();
        assert_eq!(dirty.len(), 2);
        assert_eq!(dirty[0].x, 0);
        assert_eq!(dirty[0].y, 0);
        assert_eq!(dirty[1].x, 128);
        assert_eq!(dirty[1].y, 64);
        assert!(enc.ack_seq(1, 2));

        let mut f3 = f2.clone();
        f3.seq = 3;
        for pkt in enc.encode(&f3).unwrap() {
            let _ = dec.apply(pkt).unwrap();
        }
        assert!(dec.last_dirty_rects().is_empty());
    }
}
