use thiserror::Error;

use crate::exact_tiles::{
    validate_dimensions, ExactPacket, FrameBegin, FrameEnd, TileBatch, TileEncoding, TileRect,
    MAX_EDGE, TILE_SIZE,
};
use crate::motion::MediaMode;

const TAG_HOST_READY: u8 = 1;
const TAG_REQUEST_STREAM: u8 = 2;
const TAG_EXACT_BEGIN: u8 = 3;
const TAG_EXACT_TILE: u8 = 4;
const TAG_EXACT_END: u8 = 5;
const TAG_ACK_FRAME: u8 = 6;
const TAG_NEED_FULL: u8 = 7;
const TAG_POINTER_ABS: u8 = 8;
const TAG_POINTER_BUTTON: u8 = 9;
const TAG_KEYSYM: u8 = 10;
const TAG_REVOKE_NOTICE: u8 = 11;
const TAG_MOTION_FRAME: u8 = 12;
const TAG_SET_MEDIA_MODE: u8 = 13;
const TAG_H264_FRAME: u8 = 14;
const TAG_POINTER_AXIS: u8 = 15;
const TAG_RELEASE_ALL_INPUT: u8 = 16;
const TAG_SET_MAX_EDGE: u8 = 17;
const TAG_CLIPBOARD_TEXT: u8 = 18;
const TAG_CLIPBOARD_PULL_REQ: u8 = 19;
const TAG_FILE_LIST_REQ: u8 = 20;
const TAG_FILE_LIST_RESP: u8 = 21;
const TAG_FILE_SEND_BEGIN: u8 = 22;
const TAG_FILE_CHUNK: u8 = 23;
const TAG_FILE_TRANSFER_ACK: u8 = 24;
const TAG_FILE_PULL_REQ: u8 = 25;
const TAG_AUTH_REQUEST: u8 = 26;
const TAG_AUTH_FAILED: u8 = 27;
const TAG_HOST_ACTION: u8 = 28;
const TAG_HOST_ACTION_RESULT: u8 = 29;
const TAG_CLIPBOARD_FILE_BATCH_COMMIT: u8 = 30;
const TAG_FILE_CHUNK_ZSTD: u8 = 31;
const TAG_CLIPBOARD_FILE_OFFER: u8 = 32;
const TAG_CLIPBOARD_FILE_PULL: u8 = 33;
const TAG_TERMINAL_OPEN: u8 = 34;
const TAG_TERMINAL_INPUT: u8 = 35;
const TAG_TERMINAL_RESIZE: u8 = 36;
const TAG_TERMINAL_CLOSE: u8 = 37;
const TAG_TERMINAL_OUTPUT: u8 = 38;
const TAG_TERMINAL_CLOSED: u8 = 39;
const TAG_TUNNEL_OPEN: u8 = 40;
const TAG_TUNNEL_OPENED: u8 = 41;
const TAG_TUNNEL_DATA: u8 = 42;
const TAG_TUNNEL_CLOSE: u8 = 43;

const MAX_STRING_LEN: usize = 256;
const MAX_CLIPBOARD_BYTES: usize = 64 * 1024;
const MAX_TERMINAL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_TUNNEL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CLIPBOARD_BATCH_FILES: usize = 64;
const MAX_FILE_ENTRIES: usize = 512;
pub const MAX_FILE_CHUNK_BYTES: usize = 256 * 1024;
const MAX_STREAMS: usize = 16;
const MAX_TILE_WIRE_BYTES: usize = (TILE_SIZE as usize) * (TILE_SIZE as usize) * 4 + 4096;
const MAX_MOTION_WIRE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum WireError {
    #[error("truncated wire message")]
    Truncated,
    #[error("unknown wire message tag {0}")]
    UnknownTag(u8),
    #[error("invalid utf-8 string")]
    InvalidUtf8,
    #[error("value exceeds wire limit: {0}")]
    LimitExceeded(&'static str),
    #[error("invalid tile encoding byte {0}")]
    InvalidEncoding(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostActionKind {
    LockScreen,
    UnlockScreen,
    SetPrivacyMode(bool),
}

impl HostActionKind {
    fn to_u8(self) -> u8 {
        match self {
            Self::LockScreen => 1,
            Self::UnlockScreen => 2,
            Self::SetPrivacyMode(true) => 3,
            Self::SetPrivacyMode(false) => 4,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WireError> {
        match v {
            1 => Ok(Self::LockScreen),
            2 => Ok(Self::UnlockScreen),
            3 => Ok(Self::SetPrivacyMode(true)),
            4 => Ok(Self::SetPrivacyMode(false)),
            other => Err(WireError::InvalidEncoding(other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamDescriptor {
    pub index: u32,
    pub node_id: u32,
    pub mapping_id: String,
    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntryMeta {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionMessage {
    HostReady {
        streams: Vec<StreamDescriptor>,
        active_stream_index: u32,
        can_input: bool,
    },
    RequestStream {
        stream_index: u32,
    },
    Exact(ExactPacket),
    AckFrame {
        epoch: u64,
        seq: u64,
    },
    NeedFull,
    PointerAbs {
        stream_node_id: u32,
        x: f64,
        y: f64,
    },
    PointerButton {
        button: i32,
        down: bool,
    },
    KeySym {
        keysym: i32,
        down: bool,
    },
    RevokeNotice {
        reason: String,
    },
    MotionFrame {
        epoch: u64,
        seq: u64,
        display_id: String,
        orig_width: u32,
        orig_height: u32,
        jpeg_width: u32,
        jpeg_height: u32,
        jpeg: Vec<u8>,
    },
    SetMediaMode {
        mode: MediaMode,
    },
    H264Frame {
        epoch: u64,
        seq: u64,
        captured_at_ms: u64,
        display_id: String,
        orig_width: u32,
        orig_height: u32,
        coded_width: u32,
        coded_height: u32,
        is_keyframe: bool,
        annex_b: Vec<u8>,
    },
    PointerAxis {
        dx: f64,
        dy: f64,
    },
    ReleaseAllInput,
    SetMaxEdge {
        max_edge: u32,
    },
    ClipboardText {
        text: String,
    },
    ClipboardPullReq,
    FileListReq {
        rel_path: String,
    },
    FileListResp {
        rel_path: String,
        entries: Vec<FileEntryMeta>,
        error: Option<String>,
    },
    FileSendBegin {
        transfer_id: u64,
        rel_path: String,
        total_bytes: u64,
        sha256: [u8; 32],
    },
    FileChunk {
        transfer_id: u64,
        offset: u64,
        data: Vec<u8>,
    },
    FileTransferAck {
        transfer_id: u64,
        ok: bool,
        detail: String,
    },
    FilePullReq {
        rel_path: String,
    },
    /// Sent by controller immediately after encrypted handshake to authenticate with host password.
    AuthRequest {
        password: String,
        file_only: bool,
    },
    /// Sent by host when password authentication fails or is temporarily locked out.
    AuthFailed {
        reason: String,
    },
    /// Sent by controller to request a privileged/OS-level host action (lock, unlock, privacy mode).
    HostAction {
        action: HostActionKind,
    },
    /// Sent by host reporting the outcome of a `HostAction` request.
    HostActionResult {
        ok: bool,
        message: String,
    },
    /// Signals that a clipboard-initiated file batch has finished streaming; the receiver
    /// verifies all staged files in `rel_paths` and publishes them to its OS file clipboard.
    ClipboardFileBatchCommit {
        batch_id: u64,
        rel_paths: Vec<String>,
    },
    /// Zstd-compressed file chunk (adaptive: only used when compressed size < raw size).
    FileChunkZstd {
        transfer_id: u64,
        offset: u64,
        raw_len: u32,
        zstd_data: Vec<u8>,
    },
    /// Lightweight metadata-only offer for large clipboard files (zero bytes transferred until pasted).
    ClipboardFileOffer {
        offer_id: u64,
        file_count: u32,
        total_bytes: u64,
        summary: String,
    },
    /// Requests the peer to stream a previously offered large clipboard file batch on demand.
    ClipboardFilePull {
        offer_id: u64,
    },
    /// Opens a zero-SSH encrypted remote shell session on the host.
    TerminalOpen {
        session_id: u32,
        cols: u16,
        rows: u16,
    },
    /// Sends UTF-8 / raw bytes to an active remote shell session.
    TerminalInput {
        session_id: u32,
        data: Vec<u8>,
    },
    /// Updates remote terminal geometry hint.
    TerminalResize {
        session_id: u32,
        cols: u16,
        rows: u16,
    },
    /// Closes an active remote shell session.
    TerminalClose {
        session_id: u32,
    },
    /// Streams stdout/stderr output from an active remote shell session.
    TerminalOutput {
        session_id: u32,
        data: Vec<u8>,
    },
    /// Signals that a remote shell session has exited or was denied by policy.
    TerminalClosed {
        session_id: u32,
        exit_code: i32,
        reason: String,
    },
    /// Requests the host to open a local TCP forward to `target_host:target_port`.
    TunnelOpen {
        tunnel_id: u32,
        target_host: String,
        target_port: u16,
    },
    /// Reports whether the host accepted and connected the requested tunnel.
    TunnelOpened {
        tunnel_id: u32,
        ok: bool,
        error: String,
    },
    /// Bidirectional payload bytes for an active port-forward tunnel.
    TunnelData {
        tunnel_id: u32,
        data: Vec<u8>,
    },
    /// Closes an active port-forward tunnel.
    TunnelClose {
        tunnel_id: u32,
        reason: String,
    },
}

fn push_str(out: &mut Vec<u8>, s: &str) -> Result<(), WireError> {
    if s.len() > MAX_STRING_LEN {
        return Err(WireError::LimitExceeded("string"));
    }
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let end = self.pos.checked_add(n).ok_or(WireError::Truncated)?;
        if end > self.buf.len() {
            return Err(WireError::Truncated);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, WireError> {
        Ok(self.u8()? != 0)
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        let b: [u8; 2] = self.take(2)?.try_into().map_err(|_| WireError::Truncated)?;
        Ok(u16::from_le_bytes(b))
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        let b: [u8; 4] = self.take(4)?.try_into().map_err(|_| WireError::Truncated)?;
        Ok(u32::from_le_bytes(b))
    }

    fn i32(&mut self) -> Result<i32, WireError> {
        let b: [u8; 4] = self.take(4)?.try_into().map_err(|_| WireError::Truncated)?;
        Ok(i32::from_le_bytes(b))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        let b: [u8; 8] = self.take(8)?.try_into().map_err(|_| WireError::Truncated)?;
        Ok(u64::from_le_bytes(b))
    }

    fn f64(&mut self) -> Result<f64, WireError> {
        let b: [u8; 8] = self.take(8)?.try_into().map_err(|_| WireError::Truncated)?;
        Ok(f64::from_le_bytes(b))
    }

    fn string(&mut self) -> Result<String, WireError> {
        let len = self.u16()? as usize;
        if len > MAX_STRING_LEN {
            return Err(WireError::LimitExceeded("string"));
        }
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| WireError::InvalidUtf8)
    }
}

impl SessionMessage {
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        match self {
            Self::HostReady {
                streams,
                active_stream_index,
                can_input,
            } => {
                if streams.len() > MAX_STREAMS {
                    return Err(WireError::LimitExceeded("streams"));
                }
                out.push(TAG_HOST_READY);
                out.extend_from_slice(&active_stream_index.to_le_bytes());
                out.push(u8::from(*can_input));
                out.push(streams.len() as u8);
                for s in streams {
                    out.extend_from_slice(&s.index.to_le_bytes());
                    out.extend_from_slice(&s.node_id.to_le_bytes());
                    push_str(&mut out, &s.mapping_id)?;
                    out.extend_from_slice(&s.width.to_le_bytes());
                    out.extend_from_slice(&s.height.to_le_bytes());
                    out.extend_from_slice(&s.pos_x.to_le_bytes());
                    out.extend_from_slice(&s.pos_y.to_le_bytes());
                }
            }
            Self::RequestStream { stream_index } => {
                out.push(TAG_REQUEST_STREAM);
                out.extend_from_slice(&stream_index.to_le_bytes());
            }
            Self::Exact(ExactPacket::Begin(b)) => {
                out.push(TAG_EXACT_BEGIN);
                out.extend_from_slice(&b.epoch.to_le_bytes());
                out.extend_from_slice(&b.seq.to_le_bytes());
                match b.base_seq {
                    Some(v) => {
                        out.push(1);
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    None => out.push(0),
                }
                push_str(&mut out, &b.display_id)?;
                out.extend_from_slice(&b.width.to_le_bytes());
                out.extend_from_slice(&b.height.to_le_bytes());
                out.extend_from_slice(&b.tile_count.to_le_bytes());
            }
            Self::Exact(ExactPacket::Tile(t)) => {
                if t.bytes.len() > MAX_TILE_WIRE_BYTES {
                    return Err(WireError::LimitExceeded("tile_bytes"));
                }
                out.push(TAG_EXACT_TILE);
                out.extend_from_slice(&t.index.to_le_bytes());
                out.extend_from_slice(&t.rect.x.to_le_bytes());
                out.extend_from_slice(&t.rect.y.to_le_bytes());
                out.extend_from_slice(&t.rect.width.to_le_bytes());
                out.extend_from_slice(&t.rect.height.to_le_bytes());
                out.push(match t.encoding {
                    TileEncoding::Raw => 0,
                    TileEncoding::Zstd => 1,
                });
                out.extend_from_slice(&(t.decoded_len as u32).to_le_bytes());
                out.extend_from_slice(&(t.bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&t.bytes);
            }
            Self::Exact(ExactPacket::End(e)) => {
                out.push(TAG_EXACT_END);
                out.extend_from_slice(&e.epoch.to_le_bytes());
                out.extend_from_slice(&e.seq.to_le_bytes());
                out.extend_from_slice(&e.sha256);
            }
            Self::AckFrame { epoch, seq } => {
                out.push(TAG_ACK_FRAME);
                out.extend_from_slice(&epoch.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
            }
            Self::NeedFull => out.push(TAG_NEED_FULL),
            Self::PointerAbs {
                stream_node_id,
                x,
                y,
            } => {
                out.push(TAG_POINTER_ABS);
                out.extend_from_slice(&stream_node_id.to_le_bytes());
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
            Self::PointerButton { button, down } => {
                out.push(TAG_POINTER_BUTTON);
                out.extend_from_slice(&button.to_le_bytes());
                out.push(u8::from(*down));
            }
            Self::KeySym { keysym, down } => {
                out.push(TAG_KEYSYM);
                out.extend_from_slice(&keysym.to_le_bytes());
                out.push(u8::from(*down));
            }
            Self::RevokeNotice { reason } => {
                out.push(TAG_REVOKE_NOTICE);
                push_str(&mut out, reason)?;
            }
            Self::MotionFrame {
                epoch,
                seq,
                display_id,
                orig_width,
                orig_height,
                jpeg_width,
                jpeg_height,
                jpeg,
            } => {
                if jpeg.len() > MAX_MOTION_WIRE_BYTES {
                    return Err(WireError::LimitExceeded("motion_bytes"));
                }
                out.push(TAG_MOTION_FRAME);
                out.extend_from_slice(&epoch.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                push_str(&mut out, display_id)?;
                out.extend_from_slice(&orig_width.to_le_bytes());
                out.extend_from_slice(&orig_height.to_le_bytes());
                out.extend_from_slice(&jpeg_width.to_le_bytes());
                out.extend_from_slice(&jpeg_height.to_le_bytes());
                out.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
                out.extend_from_slice(jpeg);
            }
            Self::SetMediaMode { mode } => {
                out.push(TAG_SET_MEDIA_MODE);
                out.push(mode.as_u8());
            }
            Self::H264Frame {
                epoch,
                seq,
                captured_at_ms,
                display_id,
                orig_width,
                orig_height,
                coded_width,
                coded_height,
                is_keyframe,
                annex_b,
            } => {
                if annex_b.len() > MAX_MOTION_WIRE_BYTES {
                    return Err(WireError::LimitExceeded("h264_bytes"));
                }
                out.push(TAG_H264_FRAME);
                out.extend_from_slice(&epoch.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(&captured_at_ms.to_le_bytes());
                push_str(&mut out, display_id)?;
                out.extend_from_slice(&orig_width.to_le_bytes());
                out.extend_from_slice(&orig_height.to_le_bytes());
                out.extend_from_slice(&coded_width.to_le_bytes());
                out.extend_from_slice(&coded_height.to_le_bytes());
                out.push(u8::from(*is_keyframe));
                out.extend_from_slice(&(annex_b.len() as u32).to_le_bytes());
                out.extend_from_slice(annex_b);
            }
            Self::PointerAxis { dx, dy } => {
                out.push(TAG_POINTER_AXIS);
                out.extend_from_slice(&dx.to_le_bytes());
                out.extend_from_slice(&dy.to_le_bytes());
            }
            Self::ReleaseAllInput => out.push(TAG_RELEASE_ALL_INPUT),
            Self::SetMaxEdge { max_edge } => {
                out.push(TAG_SET_MAX_EDGE);
                out.extend_from_slice(&max_edge.to_le_bytes());
            }
            Self::ClipboardText { text } => {
                if text.len() > MAX_CLIPBOARD_BYTES {
                    return Err(WireError::LimitExceeded("clipboard_bytes"));
                }
                out.push(TAG_CLIPBOARD_TEXT);
                out.extend_from_slice(&(text.len() as u32).to_le_bytes());
                out.extend_from_slice(text.as_bytes());
            }
            Self::ClipboardPullReq => out.push(TAG_CLIPBOARD_PULL_REQ),
            Self::FileListReq { rel_path } => {
                out.push(TAG_FILE_LIST_REQ);
                push_str(&mut out, rel_path)?;
            }
            Self::FileListResp {
                rel_path,
                entries,
                error,
            } => {
                if entries.len() > MAX_FILE_ENTRIES {
                    return Err(WireError::LimitExceeded("file_entries"));
                }
                out.push(TAG_FILE_LIST_RESP);
                push_str(&mut out, rel_path)?;
                match error {
                    Some(e) => {
                        out.push(1);
                        push_str(&mut out, e)?;
                    }
                    None => out.push(0),
                }
                out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
                for item in entries {
                    push_str(&mut out, &item.name)?;
                    out.push(u8::from(item.is_dir));
                    out.extend_from_slice(&item.size.to_le_bytes());
                }
            }
            Self::FileSendBegin {
                transfer_id,
                rel_path,
                total_bytes,
                sha256,
            } => {
                out.push(TAG_FILE_SEND_BEGIN);
                out.extend_from_slice(&transfer_id.to_le_bytes());
                push_str(&mut out, rel_path)?;
                out.extend_from_slice(&total_bytes.to_le_bytes());
                out.extend_from_slice(sha256);
            }
            Self::FileChunk {
                transfer_id,
                offset,
                data,
            } => {
                if data.len() > MAX_FILE_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("file_chunk"));
                }
                out.push(TAG_FILE_CHUNK);
                out.extend_from_slice(&transfer_id.to_le_bytes());
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            Self::FileTransferAck {
                transfer_id,
                ok,
                detail,
            } => {
                out.push(TAG_FILE_TRANSFER_ACK);
                out.extend_from_slice(&transfer_id.to_le_bytes());
                out.push(u8::from(*ok));
                push_str(&mut out, detail)?;
            }
            Self::FilePullReq { rel_path } => {
                out.push(TAG_FILE_PULL_REQ);
                push_str(&mut out, rel_path)?;
            }
            Self::AuthRequest {
                password,
                file_only,
            } => {
                out.push(TAG_AUTH_REQUEST);
                push_str(&mut out, password)?;
                out.push(u8::from(*file_only));
            }
            Self::AuthFailed { reason } => {
                out.push(TAG_AUTH_FAILED);
                push_str(&mut out, reason)?;
            }
            Self::HostAction { action } => {
                out.push(TAG_HOST_ACTION);
                out.push(action.to_u8());
            }
            Self::HostActionResult { ok, message } => {
                out.push(TAG_HOST_ACTION_RESULT);
                out.push(u8::from(*ok));
                push_str(&mut out, message)?;
            }
            Self::ClipboardFileBatchCommit {
                batch_id,
                rel_paths,
            } => {
                if rel_paths.len() > MAX_CLIPBOARD_BATCH_FILES {
                    return Err(WireError::LimitExceeded("clipboard_batch_files"));
                }
                out.push(TAG_CLIPBOARD_FILE_BATCH_COMMIT);
                out.extend_from_slice(&batch_id.to_le_bytes());
                out.extend_from_slice(&(rel_paths.len() as u16).to_le_bytes());
                for p in rel_paths {
                    push_str(&mut out, p)?;
                }
            }
            Self::FileChunkZstd {
                transfer_id,
                offset,
                raw_len,
                zstd_data,
            } => {
                if (*raw_len as usize) > MAX_FILE_CHUNK_BYTES
                    || zstd_data.len() > MAX_FILE_CHUNK_BYTES
                {
                    return Err(WireError::LimitExceeded("file_chunk_zstd"));
                }
                out.push(TAG_FILE_CHUNK_ZSTD);
                out.extend_from_slice(&transfer_id.to_le_bytes());
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(&raw_len.to_le_bytes());
                out.extend_from_slice(&(zstd_data.len() as u32).to_le_bytes());
                out.extend_from_slice(zstd_data);
            }
            Self::ClipboardFileOffer {
                offer_id,
                file_count,
                total_bytes,
                summary,
            } => {
                out.push(TAG_CLIPBOARD_FILE_OFFER);
                out.extend_from_slice(&offer_id.to_le_bytes());
                out.extend_from_slice(&file_count.to_le_bytes());
                out.extend_from_slice(&total_bytes.to_le_bytes());
                push_str(&mut out, summary)?;
            }
            Self::ClipboardFilePull { offer_id } => {
                out.push(TAG_CLIPBOARD_FILE_PULL);
                out.extend_from_slice(&offer_id.to_le_bytes());
            }
            Self::TerminalOpen {
                session_id,
                cols,
                rows,
            } => {
                out.push(TAG_TERMINAL_OPEN);
                out.extend_from_slice(&session_id.to_le_bytes());
                out.extend_from_slice(&cols.to_le_bytes());
                out.extend_from_slice(&rows.to_le_bytes());
            }
            Self::TerminalInput { session_id, data } => {
                if data.len() > MAX_TERMINAL_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("terminal_input"));
                }
                out.push(TAG_TERMINAL_INPUT);
                out.extend_from_slice(&session_id.to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            Self::TerminalResize {
                session_id,
                cols,
                rows,
            } => {
                out.push(TAG_TERMINAL_RESIZE);
                out.extend_from_slice(&session_id.to_le_bytes());
                out.extend_from_slice(&cols.to_le_bytes());
                out.extend_from_slice(&rows.to_le_bytes());
            }
            Self::TerminalClose { session_id } => {
                out.push(TAG_TERMINAL_CLOSE);
                out.extend_from_slice(&session_id.to_le_bytes());
            }
            Self::TerminalOutput { session_id, data } => {
                if data.len() > MAX_TERMINAL_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("terminal_output"));
                }
                out.push(TAG_TERMINAL_OUTPUT);
                out.extend_from_slice(&session_id.to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            Self::TerminalClosed {
                session_id,
                exit_code,
                reason,
            } => {
                out.push(TAG_TERMINAL_CLOSED);
                out.extend_from_slice(&session_id.to_le_bytes());
                out.extend_from_slice(&exit_code.to_le_bytes());
                push_str(&mut out, reason)?;
            }
            Self::TunnelOpen {
                tunnel_id,
                target_host,
                target_port,
            } => {
                out.push(TAG_TUNNEL_OPEN);
                out.extend_from_slice(&tunnel_id.to_le_bytes());
                push_str(&mut out, target_host)?;
                out.extend_from_slice(&target_port.to_le_bytes());
            }
            Self::TunnelOpened {
                tunnel_id,
                ok,
                error,
            } => {
                out.push(TAG_TUNNEL_OPENED);
                out.extend_from_slice(&tunnel_id.to_le_bytes());
                out.push(u8::from(*ok));
                push_str(&mut out, error)?;
            }
            Self::TunnelData { tunnel_id, data } => {
                if data.len() > MAX_TUNNEL_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("tunnel_data"));
                }
                out.push(TAG_TUNNEL_DATA);
                out.extend_from_slice(&tunnel_id.to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            Self::TunnelClose { tunnel_id, reason } => {
                out.push(TAG_TUNNEL_CLOSE);
                out.extend_from_slice(&tunnel_id.to_le_bytes());
                push_str(&mut out, reason)?;
            }
        }
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut c = Cursor::new(buf);
        match c.u8()? {
            TAG_HOST_READY => {
                let active_stream_index = c.u32()?;
                let can_input = c.bool()?;
                let count = c.u8()? as usize;
                if count > MAX_STREAMS {
                    return Err(WireError::LimitExceeded("streams"));
                }
                let mut streams = Vec::with_capacity(count);
                for _ in 0..count {
                    streams.push(StreamDescriptor {
                        index: c.u32()?,
                        node_id: c.u32()?,
                        mapping_id: c.string()?,
                        width: c.u32()?,
                        height: c.u32()?,
                        pos_x: c.i32()?,
                        pos_y: c.i32()?,
                    });
                }
                Ok(Self::HostReady {
                    streams,
                    active_stream_index,
                    can_input,
                })
            }
            TAG_REQUEST_STREAM => Ok(Self::RequestStream {
                stream_index: c.u32()?,
            }),
            TAG_EXACT_BEGIN => {
                let epoch = c.u64()?;
                let seq = c.u64()?;
                let base_seq = if c.bool()? { Some(c.u64()?) } else { None };
                let display_id = c.string()?;
                let width = c.u32()?;
                let height = c.u32()?;
                let tile_count = c.u32()?;
                if validate_dimensions(width, height).is_err() {
                    return Err(WireError::LimitExceeded("dimensions"));
                }
                Ok(Self::Exact(ExactPacket::Begin(FrameBegin {
                    epoch,
                    seq,
                    base_seq,
                    display_id,
                    width,
                    height,
                    tile_count,
                })))
            }
            TAG_EXACT_TILE => {
                let index = c.u32()?;
                let x = c.u32()?;
                let y = c.u32()?;
                let width = c.u32()?;
                let height = c.u32()?;
                if width > MAX_EDGE || height > MAX_EDGE {
                    return Err(WireError::LimitExceeded("tile_dimensions"));
                }
                let encoding = match c.u8()? {
                    0 => TileEncoding::Raw,
                    1 => TileEncoding::Zstd,
                    other => return Err(WireError::InvalidEncoding(other)),
                };
                let decoded_len = c.u32()? as usize;
                let byte_len = c.u32()? as usize;
                if byte_len > MAX_TILE_WIRE_BYTES || decoded_len > MAX_TILE_WIRE_BYTES {
                    return Err(WireError::LimitExceeded("tile_bytes"));
                }
                let bytes = c.take(byte_len)?.to_vec();
                Ok(Self::Exact(ExactPacket::Tile(TileBatch {
                    index,
                    rect: TileRect {
                        x,
                        y,
                        width,
                        height,
                    },
                    encoding,
                    decoded_len,
                    bytes,
                })))
            }
            TAG_EXACT_END => {
                let epoch = c.u64()?;
                let seq = c.u64()?;
                let sha256: [u8; 32] = c
                    .take(32)?
                    .try_into()
                    .map_err(|_| WireError::Truncated)?;
                Ok(Self::Exact(ExactPacket::End(FrameEnd {
                    epoch,
                    seq,
                    sha256,
                })))
            }
            TAG_ACK_FRAME => Ok(Self::AckFrame {
                epoch: c.u64()?,
                seq: c.u64()?,
            }),
            TAG_NEED_FULL => Ok(Self::NeedFull),
            TAG_POINTER_ABS => Ok(Self::PointerAbs {
                stream_node_id: c.u32()?,
                x: c.f64()?,
                y: c.f64()?,
            }),
            TAG_POINTER_BUTTON => Ok(Self::PointerButton {
                button: c.i32()?,
                down: c.bool()?,
            }),
            TAG_KEYSYM => Ok(Self::KeySym {
                keysym: c.i32()?,
                down: c.bool()?,
            }),
            TAG_REVOKE_NOTICE => Ok(Self::RevokeNotice { reason: c.string()? }),
            TAG_MOTION_FRAME => {
                let epoch = c.u64()?;
                let seq = c.u64()?;
                let display_id = c.string()?;
                let orig_width = c.u32()?;
                let orig_height = c.u32()?;
                let jpeg_width = c.u32()?;
                let jpeg_height = c.u32()?;
                if validate_dimensions(orig_width, orig_height).is_err()
                    || validate_dimensions(jpeg_width, jpeg_height).is_err()
                {
                    return Err(WireError::LimitExceeded("dimensions"));
                }
                let len = c.u32()? as usize;
                if len > MAX_MOTION_WIRE_BYTES {
                    return Err(WireError::LimitExceeded("motion_bytes"));
                }
                let jpeg = c.take(len)?.to_vec();
                Ok(Self::MotionFrame {
                    epoch,
                    seq,
                    display_id,
                    orig_width,
                    orig_height,
                    jpeg_width,
                    jpeg_height,
                    jpeg,
                })
            }
            TAG_SET_MEDIA_MODE => {
                let b = c.u8()?;
                let mode = MediaMode::from_u8(b).ok_or(WireError::InvalidEncoding(b))?;
                Ok(Self::SetMediaMode { mode })
            }
            TAG_H264_FRAME => {
                let epoch = c.u64()?;
                let seq = c.u64()?;
                let captured_at_ms = c.u64()?;
                let display_id = c.string()?;
                let orig_width = c.u32()?;
                let orig_height = c.u32()?;
                let coded_width = c.u32()?;
                let coded_height = c.u32()?;
                if validate_dimensions(orig_width, orig_height).is_err()
                    || validate_dimensions(coded_width, coded_height).is_err()
                {
                    return Err(WireError::LimitExceeded("dimensions"));
                }
                let is_keyframe = c.bool()?;
                let len = c.u32()? as usize;
                if len > MAX_MOTION_WIRE_BYTES {
                    return Err(WireError::LimitExceeded("h264_bytes"));
                }
                let annex_b = c.take(len)?.to_vec();
                Ok(Self::H264Frame {
                    epoch,
                    seq,
                    captured_at_ms,
                    display_id,
                    orig_width,
                    orig_height,
                    coded_width,
                    coded_height,
                    is_keyframe,
                    annex_b,
                })
            }
            TAG_POINTER_AXIS => Ok(Self::PointerAxis {
                dx: c.f64()?,
                dy: c.f64()?,
            }),
            TAG_RELEASE_ALL_INPUT => Ok(Self::ReleaseAllInput),
            TAG_SET_MAX_EDGE => Ok(Self::SetMaxEdge { max_edge: c.u32()? }),
            TAG_CLIPBOARD_TEXT => {
                let len = c.u32()? as usize;
                if len > MAX_CLIPBOARD_BYTES {
                    return Err(WireError::LimitExceeded("clipboard_bytes"));
                }
                let bytes = c.take(len)?;
                let text = std::str::from_utf8(bytes)
                    .map(str::to_owned)
                    .map_err(|_| WireError::InvalidUtf8)?;
                Ok(Self::ClipboardText { text })
            }
            TAG_CLIPBOARD_PULL_REQ => Ok(Self::ClipboardPullReq),
            TAG_FILE_LIST_REQ => Ok(Self::FileListReq {
                rel_path: c.string()?,
            }),
            TAG_FILE_LIST_RESP => {
                let rel_path = c.string()?;
                let error = if c.bool()? { Some(c.string()?) } else { None };
                let count = c.u16()? as usize;
                if count > MAX_FILE_ENTRIES {
                    return Err(WireError::LimitExceeded("file_entries"));
                }
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    entries.push(FileEntryMeta {
                        name: c.string()?,
                        is_dir: c.bool()?,
                        size: c.u64()?,
                    });
                }
                Ok(Self::FileListResp {
                    rel_path,
                    entries,
                    error,
                })
            }
            TAG_FILE_SEND_BEGIN => {
                let transfer_id = c.u64()?;
                let rel_path = c.string()?;
                let total_bytes = c.u64()?;
                let sha256: [u8; 32] = c
                    .take(32)?
                    .try_into()
                    .map_err(|_| WireError::Truncated)?;
                Ok(Self::FileSendBegin {
                    transfer_id,
                    rel_path,
                    total_bytes,
                    sha256,
                })
            }
            TAG_FILE_CHUNK => {
                let transfer_id = c.u64()?;
                let offset = c.u64()?;
                let len = c.u32()? as usize;
                if len > MAX_FILE_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("file_chunk"));
                }
                let data = c.take(len)?.to_vec();
                Ok(Self::FileChunk {
                    transfer_id,
                    offset,
                    data,
                })
            }
            TAG_FILE_TRANSFER_ACK => Ok(Self::FileTransferAck {
                transfer_id: c.u64()?,
                ok: c.bool()?,
                detail: c.string()?,
            }),
            TAG_FILE_PULL_REQ => Ok(Self::FilePullReq {
                rel_path: c.string()?,
            }),
            TAG_AUTH_REQUEST => Ok(Self::AuthRequest {
                password: c.string()?,
                file_only: c.bool()?,
            }),
            TAG_AUTH_FAILED => Ok(Self::AuthFailed {
                reason: c.string()?,
            }),
            TAG_HOST_ACTION => Ok(Self::HostAction {
                action: HostActionKind::from_u8(c.u8()?)?,
            }),
            TAG_HOST_ACTION_RESULT => Ok(Self::HostActionResult {
                ok: c.bool()?,
                message: c.string()?,
            }),
            TAG_CLIPBOARD_FILE_BATCH_COMMIT => {
                let batch_id = c.u64()?;
                let count = c.u16()? as usize;
                if count > MAX_CLIPBOARD_BATCH_FILES {
                    return Err(WireError::LimitExceeded("clipboard_batch_files"));
                }
                let mut rel_paths = Vec::with_capacity(count);
                for _ in 0..count {
                    rel_paths.push(c.string()?);
                }
                Ok(Self::ClipboardFileBatchCommit {
                    batch_id,
                    rel_paths,
                })
            }
            TAG_FILE_CHUNK_ZSTD => {
                let transfer_id = c.u64()?;
                let offset = c.u64()?;
                let raw_len = c.u32()?;
                let zlen = c.u32()? as usize;
                if (raw_len as usize) > MAX_FILE_CHUNK_BYTES || zlen > MAX_FILE_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("file_chunk_zstd"));
                }
                let zstd_data = c.take(zlen)?.to_vec();
                Ok(Self::FileChunkZstd {
                    transfer_id,
                    offset,
                    raw_len,
                    zstd_data,
                })
            }
            TAG_CLIPBOARD_FILE_OFFER => Ok(Self::ClipboardFileOffer {
                offer_id: c.u64()?,
                file_count: c.u32()?,
                total_bytes: c.u64()?,
                summary: c.string()?,
            }),
            TAG_CLIPBOARD_FILE_PULL => Ok(Self::ClipboardFilePull { offer_id: c.u64()? }),
            TAG_TERMINAL_OPEN => Ok(Self::TerminalOpen {
                session_id: c.u32()?,
                cols: c.u16()?,
                rows: c.u16()?,
            }),
            TAG_TERMINAL_INPUT => {
                let session_id = c.u32()?;
                let len = c.u32()? as usize;
                if len > MAX_TERMINAL_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("terminal_input"));
                }
                Ok(Self::TerminalInput {
                    session_id,
                    data: c.take(len)?.to_vec(),
                })
            }
            TAG_TERMINAL_RESIZE => Ok(Self::TerminalResize {
                session_id: c.u32()?,
                cols: c.u16()?,
                rows: c.u16()?,
            }),
            TAG_TERMINAL_CLOSE => Ok(Self::TerminalClose {
                session_id: c.u32()?,
            }),
            TAG_TERMINAL_OUTPUT => {
                let session_id = c.u32()?;
                let len = c.u32()? as usize;
                if len > MAX_TERMINAL_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("terminal_output"));
                }
                Ok(Self::TerminalOutput {
                    session_id,
                    data: c.take(len)?.to_vec(),
                })
            }
            TAG_TERMINAL_CLOSED => Ok(Self::TerminalClosed {
                session_id: c.u32()?,
                exit_code: c.i32()?,
                reason: c.string()?,
            }),
            TAG_TUNNEL_OPEN => Ok(Self::TunnelOpen {
                tunnel_id: c.u32()?,
                target_host: c.string()?,
                target_port: c.u16()?,
            }),
            TAG_TUNNEL_OPENED => Ok(Self::TunnelOpened {
                tunnel_id: c.u32()?,
                ok: c.bool()?,
                error: c.string()?,
            }),
            TAG_TUNNEL_DATA => {
                let tunnel_id = c.u32()?;
                let len = c.u32()? as usize;
                if len > MAX_TUNNEL_CHUNK_BYTES {
                    return Err(WireError::LimitExceeded("tunnel_data"));
                }
                Ok(Self::TunnelData {
                    tunnel_id,
                    data: c.take(len)?.to_vec(),
                })
            }
            TAG_TUNNEL_CLOSE => Ok(Self::TunnelClose {
                tunnel_id: c.u32()?,
                reason: c.string()?,
            }),
            other => Err(WireError::UnknownTag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_session_messages_including_exact_packets() {
        let msgs = [
            SessionMessage::HostReady {
                streams: vec![StreamDescriptor {
                    index: 0,
                    node_id: 70,
                    mapping_id: "DP-1".into(),
                    width: 3840,
                    height: 2160,
                    pos_x: 2160,
                    pos_y: 0,
                }],
                active_stream_index: 0,
                can_input: true,
            },
            SessionMessage::RequestStream { stream_index: 1 },
            SessionMessage::Exact(ExactPacket::Begin(FrameBegin {
                epoch: 2,
                seq: 7,
                base_seq: Some(6),
                display_id: "DP-1".into(),
                width: 3840,
                height: 2160,
                tile_count: 1,
            })),
            SessionMessage::Exact(ExactPacket::Tile(TileBatch {
                index: 3,
                rect: TileRect {
                    x: 64,
                    y: 0,
                    width: 64,
                    height: 64,
                },
                encoding: TileEncoding::Zstd,
                decoded_len: 12_288,
                bytes: vec![1, 2, 3, 4],
            })),
            SessionMessage::Exact(ExactPacket::End(FrameEnd {
                epoch: 2,
                seq: 7,
                sha256: [0xAB; 32],
            })),
            SessionMessage::AckFrame { epoch: 2, seq: 7 },
            SessionMessage::NeedFull,
            SessionMessage::PointerAbs {
                stream_node_id: 70,
                x: 123.5,
                y: 456.25,
            },
            SessionMessage::PointerButton {
                button: 272,
                down: true,
            },
            SessionMessage::KeySym {
                keysym: 0x0061,
                down: false,
            },
            SessionMessage::RevokeNotice {
                reason: "revoked".into(),
            },
            SessionMessage::MotionFrame {
                epoch: 3,
                seq: 9,
                display_id: "HDMI-A-1".into(),
                orig_width: 2160,
                orig_height: 3840,
                jpeg_width: 1080,
                jpeg_height: 1920,
                jpeg: vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10],
            },
            SessionMessage::SetMediaMode {
                mode: MediaMode::Auto,
            },
            SessionMessage::H264Frame {
                epoch: 4,
                seq: 12,
                captured_at_ms: 1_700_000_000_123,
                display_id: "DP-1".into(),
                orig_width: 3840,
                orig_height: 2160,
                coded_width: 1920,
                coded_height: 1080,
                is_keyframe: true,
                annex_b: vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E],
            },
            SessionMessage::PointerAxis {
                dx: 0.0,
                dy: -15.5,
            },
            SessionMessage::ReleaseAllInput,
            SessionMessage::SetMaxEdge { max_edge: 1280 },
            SessionMessage::ClipboardText {
                text: "飞燕剪贴板同步测试".into(),
            },
            SessionMessage::ClipboardPullReq,
            SessionMessage::FileListReq {
                rel_path: "docs".into(),
            },
            SessionMessage::FileListResp {
                rel_path: "docs".into(),
                entries: vec![FileEntryMeta {
                    name: "notes.md".into(),
                    is_dir: false,
                    size: 1024,
                }],
                error: None,
            },
            SessionMessage::FileSendBegin {
                transfer_id: 42,
                rel_path: "docs/upload.bin".into(),
                total_bytes: 512,
                sha256: [0x5A; 32],
            },
            SessionMessage::FileChunk {
                transfer_id: 42,
                offset: 0,
                data: vec![1, 2, 3, 4],
            },
            SessionMessage::FileTransferAck {
                transfer_id: 42,
                ok: true,
                detail: "sha256 ok".into(),
            },
            SessionMessage::FilePullReq {
                rel_path: "docs/notes.md".into(),
            },
            SessionMessage::AuthRequest {
                password: "secret-pw".into(),
                file_only: false,
            },
            SessionMessage::AuthFailed {
                reason: "访问密码错误".into(),
            },
            SessionMessage::ClipboardFileBatchCommit {
                batch_id: 99,
                rel_paths: vec![".zr-clip/99/a.png".into(), ".zr-clip/99/dir/b.txt".into()],
            },
            SessionMessage::FileChunkZstd {
                transfer_id: 42,
                offset: 0,
                raw_len: 4096,
                zstd_data: vec![0x28, 0xB5, 0x2F, 0xFD],
            },
            SessionMessage::ClipboardFileOffer {
                offer_id: 7,
                file_count: 3,
                total_bytes: 512 * 1024 * 1024,
                summary: "video.mp4 等 3 项 (512.0 MB)".into(),
            },
            SessionMessage::ClipboardFilePull { offer_id: 7 },
            SessionMessage::TerminalOpen {
                session_id: 1,
                cols: 120,
                rows: 36,
            },
            SessionMessage::TerminalInput {
                session_id: 1,
                data: b"uname -a\n".to_vec(),
            },
            SessionMessage::TerminalResize {
                session_id: 1,
                cols: 140,
                rows: 40,
            },
            SessionMessage::TerminalClose { session_id: 1 },
            SessionMessage::TerminalOutput {
                session_id: 1,
                data: b"Linux zireael\n".to_vec(),
            },
            SessionMessage::TerminalClosed {
                session_id: 1,
                exit_code: 0,
                reason: "exited".into(),
            },
            SessionMessage::TunnelOpen {
                tunnel_id: 11,
                target_host: "127.0.0.1".into(),
                target_port: 8080,
            },
            SessionMessage::TunnelOpened {
                tunnel_id: 11,
                ok: true,
                error: String::new(),
            },
            SessionMessage::TunnelData {
                tunnel_id: 11,
                data: b"GET / HTTP/1.1\r\n\r\n".to_vec(),
            },
            SessionMessage::TunnelClose {
                tunnel_id: 11,
                reason: "eof".into(),
            },
        ];
        for m in msgs {
            let encoded = m.encode().unwrap();
            let decoded = SessionMessage::decode(&encoded).unwrap();
            assert_eq!(decoded, m);
        }
    }
}
