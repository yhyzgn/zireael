use bytes::{Buf, BufMut, BytesMut};
use thiserror::Error;

pub const MAX_FRAME_LENGTH: usize = 0x3FFF_FFFF;

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("frame length {0} exceeds maximum")]
    Overflow(usize),
    #[error("frame length {0} exceeds limit {1}")]
    TooLarge(usize, usize),
}

/// Encodes a payload with RustDesk / hbbs / hbbr's 1–4 byte little-endian length prefix.
pub fn encode_frame(payload: &[u8], out: &mut BytesMut) -> Result<(), FrameError> {
    let len = payload.len();
    if len <= 0x3F {
        out.put_u8((len << 2) as u8);
    } else if len <= 0x3FFF {
        out.put_u16_le(((len << 2) as u16) | 0x1);
    } else if len <= 0x3F_FFFF {
        let h = ((len << 2) as u32) | 0x2;
        out.put_u16_le((h & 0xFFFF) as u16);
        out.put_u8((h >> 16) as u8);
    } else if len <= MAX_FRAME_LENGTH {
        out.put_u32_le(((len << 2) as u32) | 0x3);
    } else {
        return Err(FrameError::Overflow(len));
    }
    out.extend_from_slice(payload);
    Ok(())
}

/// Decodes one complete frame from `src`, returning `Ok(None)` if more bytes are needed.
pub fn decode_frame(src: &mut BytesMut, max_len: usize) -> Result<Option<Vec<u8>>, FrameError> {
    if src.is_empty() {
        return Ok(None);
    }
    let head_len = ((src[0] & 0x3) + 1) as usize;
    if src.len() < head_len {
        return Ok(None);
    }
    let mut n = src[0] as usize;
    if head_len > 1 {
        n |= (src[1] as usize) << 8;
    }
    if head_len > 2 {
        n |= (src[2] as usize) << 16;
    }
    if head_len > 3 {
        n |= (src[3] as usize) << 24;
    }
    n >>= 2;
    if n > max_len {
        return Err(FrameError::TooLarge(n, max_len));
    }
    if src.len() < head_len + n {
        return Ok(None);
    }
    src.advance(head_len);
    Ok(Some(src.split_to(n).to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_header_widths() {
        for len in [0, 1, 63, 64, 16_383, 16_384] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let mut buf = BytesMut::new();
            encode_frame(&payload, &mut buf).unwrap();
            let decoded = decode_frame(&mut buf, MAX_FRAME_LENGTH).unwrap().unwrap();
            assert_eq!(decoded, payload);
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn enforces_max_packet_length() {
        let mut buf = BytesMut::new();
        encode_frame(&vec![7u8; 100], &mut buf).unwrap();
        assert!(matches!(
            decode_frame(&mut buf, 50),
            Err(FrameError::TooLarge(100, 50))
        ));
    }
}
