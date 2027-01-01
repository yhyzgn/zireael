use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ciri_access::{authorized_receive_root, authorized_send_root, resolve_whitelisted_path, AccessDecision};
use ciri_media::{FileEntryMeta, SessionMessage, MAX_FILE_CHUNK_BYTES};
use ciri_transport::SecureChannel;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;

#[derive(Clone, Debug)]
pub struct HostPolicyToggles {
    pub allow_clipboard_read: bool,
    pub allow_clipboard_write: bool,
    pub allow_file_upload: bool,
    pub allow_file_download: bool,
    pub allow_terminal: bool,
    pub allow_port_forward: bool,
    pub shared_dir: PathBuf,
    pub privacy_mode_on_connect: bool,
    pub privacy_style: String,
    pub lock_on_disconnect: bool,
    pub mute_audio_on_connect: bool,
    pub allow_remote_unlock: bool,
    pub view_only_default: bool,
}

impl Default for HostPolicyToggles {
    fn default() -> Self {
        Self {
            allow_clipboard_read: true,
            allow_clipboard_write: true,
            allow_file_upload: true,
            allow_file_download: true,
            allow_terminal: true,
            allow_port_forward: false,
            shared_dir: default_shared_dir(),
            privacy_mode_on_connect: false,
            privacy_style: "builtin".into(),
            lock_on_disconnect: false,
            mute_audio_on_connect: false,
            allow_remote_unlock: false,
            view_only_default: false,
        }
    }
}

pub fn default_shared_dir() -> PathBuf {
    crate::storage::os_home_dir().join("ZireaelShared")
}

pub fn default_local_transfer_dir() -> PathBuf {
    let dl = crate::storage::os_home_dir().join("Downloads");
    if dl.is_dir() {
        dl
    } else {
        default_shared_dir()
    }
}

pub fn ensure_dir_exists(dir: &Path) -> Result<()> {
    if !dir.exists() {
        fs::create_dir_all(dir).with_context(|| format!("create dir {}", dir.display()))?;
    }
    Ok(())
}

pub fn list_local_entries(dir: &Path) -> Result<Vec<FileEntryMeta>> {
    ensure_dir_exists(dir)?;
    let mut entries = Vec::new();
    for item in fs::read_dir(dir).with_context(|| format!("read dir {}", dir.display()))? {
        let Ok(entry) = item else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        entries.push(FileEntryMeta {
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
        });
        if entries.len() >= 512 {
            break;
        }
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

pub fn list_whitelisted_for_peer(decision: &AccessDecision, rel_path: &str) -> SessionMessage {
    let root = match authorized_receive_root(decision).or_else(|_| authorized_send_root(decision)) {
        Ok(r) => r,
        Err(err) => {
            return SessionMessage::FileListResp {
                rel_path: rel_path.to_owned(),
                entries: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };
    if let Err(err) = ensure_dir_exists(&root) {
        return SessionMessage::FileListResp {
            rel_path: rel_path.to_owned(),
            entries: Vec::new(),
            error: Some(err.to_string()),
        };
    }
    let resolved = match resolve_whitelisted_path(&root, rel_path) {
        Ok(p) => p,
        Err(err) => {
            return SessionMessage::FileListResp {
                rel_path: rel_path.to_owned(),
                entries: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };
    match list_local_entries(&resolved) {
        Ok(entries) => SessionMessage::FileListResp {
            rel_path: rel_path.to_owned(),
            entries,
            error: None,
        },
        Err(err) => SessionMessage::FileListResp {
            rel_path: rel_path.to_owned(),
            entries: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

pub fn read_system_clipboard_blocking() -> Result<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("wl-paste").arg("--no-newline").output() {
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
            }
        }
        let out = Command::new("xclip")
            .args(["-o", "-selection", "clipboard"])
            .output()
            .context("clipboard read requires wl-paste or xclip")?;
        if !out.status.success() {
            bail!("clipboard is empty or unreadable");
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("pbpaste")
            .output()
            .context("clipboard read requires pbpaste")?;
        if !out.status.success() {
            bail!("pbpaste failed");
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("powershell");
        let out = crate::host_control::hide_windows_console(&mut cmd)
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $t = Get-Clipboard -Raw; if ($null -ne $t) { [Console]::Out.Write($t) }",
            ])
            .output()
            .context("clipboard read requires PowerShell")?;
        if !out.status.success() {
            bail!("Windows clipboard is empty or unreadable");
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        bail!("clipboard read is not supported on this OS")
    }
}

pub fn write_system_clipboard_blocking(text: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(mut child) = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
        let mut child = Command::new("xclip")
            .args(["-i", "-selection", "clipboard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("clipboard write requires wl-copy or xclip")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("xclip write failed");
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .context("clipboard write requires pbcopy")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("pbcopy write failed");
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("powershell");
        let mut child = crate::host_control::hide_windows_console(&mut cmd)
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; $t = [Console]::In.ReadToEnd(); Set-Clipboard -Value $t",
            ])
            .stdin(Stdio::piped())
            .spawn()
            .context("clipboard write requires PowerShell")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("Windows Set-Clipboard failed");
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        bail!("clipboard write is not supported on this OS")
    }
}

pub struct IncomingFileTransfer {
    pub transfer_id: u64,
    pub target_path: PathBuf,
    pub temp_path: PathBuf,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub expected_sha256: [u8; 32],
    file: File,
    hasher: Sha256,
}

impl IncomingFileTransfer {
    pub fn begin_whitelisted(
        decision: &AccessDecision,
        transfer_id: u64,
        rel_path: &str,
        total_bytes: u64,
        expected_sha256: [u8; 32],
    ) -> Result<Self> {
        let root = authorized_send_root(decision)?;
        ensure_dir_exists(&root)?;
        let target_path = resolve_whitelisted_path(&root, rel_path)?;
        Self::open_target(transfer_id, target_path, total_bytes, expected_sha256)
    }

    pub fn begin_local_download(
        transfer_id: u64,
        dest_path: PathBuf,
        total_bytes: u64,
        expected_sha256: [u8; 32],
    ) -> Result<Self> {
        Self::open_target(transfer_id, dest_path, total_bytes, expected_sha256)
    }

    fn open_target(
        transfer_id: u64,
        target_path: PathBuf,
        total_bytes: u64,
        expected_sha256: [u8; 32],
    ) -> Result<Self> {
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp_path = target_path.with_extension(format!("lfpart-{transfer_id}"));
        let file = File::create(&temp_path)?;
        Ok(Self {
            transfer_id,
            target_path,
            temp_path,
            total_bytes,
            received_bytes: 0,
            expected_sha256,
            file,
            hasher: Sha256::new(),
        })
    }

    /// Appends a chunk; returns `Ok(true)` when the transfer completed and passed SHA-256 verification.
    pub fn push_chunk(&mut self, offset: u64, data: &[u8]) -> Result<bool> {
        if offset != self.received_bytes {
            bail!(
                "unexpected file chunk offset {offset}, expected {}",
                self.received_bytes
            );
        }
        self.file.write_all(data)?;
        self.hasher.update(data);
        self.received_bytes = self.received_bytes.saturating_add(data.len() as u64);
        if self.received_bytes > self.total_bytes {
            bail!("received more bytes than declared total_bytes");
        }
        if self.received_bytes == self.total_bytes {
            self.file.sync_all()?;
            let digest: [u8; 32] = self.hasher.clone().finalize().into();
            if digest != self.expected_sha256 {
                let _ = fs::remove_file(&self.temp_path);
                bail!("SHA-256 mismatch on completed file transfer");
            }
            fs::rename(&self.temp_path, &self.target_path)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn finalize_empty(self) -> Result<()> {
        if self.total_bytes != 0 {
            bail!("cannot finalize non-empty file at 0 bytes");
        }
        self.file.sync_all()?;
        let digest: [u8; 32] = self.hasher.finalize().into();
        if digest != self.expected_sha256 {
            let _ = fs::remove_file(&self.temp_path);
            bail!("SHA-256 mismatch on empty file");
        }
        fs::rename(&self.temp_path, &self.target_path)?;
        Ok(())
    }

    pub fn cleanup(self) {
        drop(self.file);
        let _ = fs::remove_file(&self.temp_path);
    }
}

/// Loop-proof clipboard change detector using SHA-256 digests so raw clipboard
/// text is never retained in memory and remote-applied text is never echoed back.
#[derive(Default)]
pub struct ClipboardSyncTracker {
    last_hash: Option<[u8; 32]>,
}

const MAX_AUTO_CLIPBOARD_BYTES: usize = 512 * 1024;

impl ClipboardSyncTracker {
    fn digest(text: &str) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        hasher.finalize().into()
    }

    /// Returns `true` if `text` is a new local clipboard change that should be synced to peer.
    pub fn observe_local(&mut self, text: &str) -> bool {
        if text.is_empty() || text.len() > MAX_AUTO_CLIPBOARD_BYTES {
            return false;
        }
        let hash = Self::digest(text);
        if self.last_hash == Some(hash) {
            return false;
        }
        self.last_hash = Some(hash);
        true
    }

    /// Records text just received from the remote peer so the next local poll will not echo it back.
    pub fn record_remote(&mut self, text: &str) {
        if !text.is_empty() && text.len() <= MAX_AUTO_CLIPBOARD_BYTES {
            self.last_hash = Some(Self::digest(text));
        }
    }
}

/// Decompresses a Zstd-encoded file chunk and validates its exact uncompressed length.
pub fn decompress_zstd_chunk(zstd_data: &[u8], raw_len: u32) -> Result<Vec<u8>> {
    let expected = raw_len as usize;
    let raw = zstd::bulk::decompress(zstd_data, expected)
        .context("zstd file chunk decompression failed")?;
    if raw.len() != expected {
        bail!(
            "zstd chunk length mismatch: expected {expected}, got {}",
            raw.len()
        );
    }
    Ok(raw)
}

/// Content-addressed deduplication cache inside `<root>/.cas/<sha256>`.
/// Enables instant 0-byte local restoration when identical files are re-copied or re-pasted.
pub fn try_restore_from_cas(
    cas_root: &Path,
    target_path: &Path,
    expected_bytes: u64,
    sha256: &[u8; 32],
) -> bool {
    let cas_file = cas_root.join(".cas").join(hex::encode(sha256));
    let Ok(meta) = fs::metadata(&cas_file) else {
        return false;
    };
    if !meta.is_file() || meta.len() != expected_bytes {
        return false;
    }
    if let Some(parent) = target_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let _ = fs::remove_file(target_path);
    fs::hard_link(&cas_file, target_path)
        .or_else(|_| fs::copy(&cas_file, target_path).map(|_| ()))
        .is_ok()
}

pub fn record_in_cas(cas_root: &Path, source_path: &Path, sha256: &[u8; 32]) {
    let cas_dir = cas_root.join(".cas");
    if fs::create_dir_all(&cas_dir).is_err() {
        return;
    }
    let cas_file = cas_dir.join(hex::encode(sha256));
    if cas_file.exists() {
        return;
    }
    let _ = fs::hard_link(source_path, &cas_file)
        .or_else(|_| fs::copy(source_path, &cas_file).map(|_| ()));
}

pub fn sha256_file(path: &Path) -> Result<(u64, [u8; 32])> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; MAX_FILE_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((total, hasher.finalize().into()))
}

pub async fn send_file_stream(
    ch: &mut SecureChannel<TcpStream>,
    transfer_id: u64,
    local_path: &Path,
    remote_rel_path: String,
) -> Result<u64> {
    let never_cancel = AtomicBool::new(false);
    send_file_stream_with_progress(
        ch,
        transfer_id,
        local_path,
        remote_rel_path,
        &never_cancel,
        |_, _, _| {},
    )
    .await
}

pub async fn send_file_stream_with_progress<F>(
    ch: &mut SecureChannel<TcpStream>,
    transfer_id: u64,
    local_path: &Path,
    remote_rel_path: String,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, u64, u64),
{
    let (total_bytes, sha256) = sha256_file(local_path)?;
    if cancel_flag.load(Ordering::Relaxed) {
        bail!("传输已取消");
    }
    let begin = SessionMessage::FileSendBegin {
        transfer_id,
        rel_path: remote_rel_path,
        total_bytes,
        sha256,
    };
    ch.send(&begin.encode()?).await?;

    let started = Instant::now();
    let mut last_report = started;
    on_progress(0, total_bytes, 0);

    let mut file = File::open(local_path)?;
    let mut buf = vec![0u8; MAX_FILE_CHUNK_BYTES];
    let mut offset = 0u64;
    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            bail!("传输已取消");
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let raw = &buf[..n];
        let chunk = if n >= 1024 {
            match zstd::bulk::compress(raw, 1) {
                Ok(zstd_data) if zstd_data.len() * 100 < n * 92 => SessionMessage::FileChunkZstd {
                    transfer_id,
                    offset,
                    raw_len: n as u32,
                    zstd_data,
                },
                _ => SessionMessage::FileChunk {
                    transfer_id,
                    offset,
                    data: raw.to_vec(),
                },
            }
        } else {
            SessionMessage::FileChunk {
                transfer_id,
                offset,
                data: raw.to_vec(),
            }
        };
        ch.send(&chunk.encode()?).await?;
        offset = offset.saturating_add(n as u64);
        if last_report.elapsed() >= Duration::from_millis(120) || offset == total_bytes {
            let elapsed_secs = started.elapsed().as_secs_f64().max(0.001);
            let bps = (offset as f64 / elapsed_secs) as u64;
            on_progress(offset, total_bytes, bps);
            last_report = Instant::now();
        }
    }
    Ok(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use ciri_access::{Capability, ReasonCode};

    #[test]
    fn incoming_file_transfer_verifies_sha256_and_writes_atomically() {
        let root = std::env::temp_dir().join(format!("lf-xfer-{}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        let src = root.join("src.bin");
        let payload = b"Zireael encrypted file transfer payload 1234567890";
        fs::write(&src, payload).unwrap();
        let (total, hash) = sha256_file(&src).unwrap();

        let mut allowed = BTreeSet::new();
        allowed.insert(Capability::FilesSend(root.display().to_string()));
        let decision = AccessDecision {
            allowed,
            denied: Vec::new(),
            policy_version: 1,
            grant_id: Some("g1".into()),
            expires_at_ms: None,
            reason: ReasonCode::Ok,
        };

        let mut inc =
            IncomingFileTransfer::begin_whitelisted(&decision, 7, "sub/dst.bin", total, hash)
                .unwrap();
        assert!(inc.push_chunk(0, payload).unwrap());
        assert_eq!(fs::read(root.join("sub/dst.bin")).unwrap(), payload);

        // Traversal attempt fails closed before creating any file.
        assert!(IncomingFileTransfer::begin_whitelisted(
            &decision,
            8,
            "../evil.bin",
            total,
            hash
        )
        .is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clipboard_sync_tracker_deduplicates_and_prevents_remote_echo_loops() {
        let mut tracker = ClipboardSyncTracker::default();
        assert!(!tracker.observe_local(""));
        assert!(tracker.observe_local("hello zireael"));
        assert!(!tracker.observe_local("hello zireael"));
        tracker.record_remote("from remote peer");
        assert!(!tracker.observe_local("from remote peer"));
        assert!(tracker.observe_local("new local copy"));
    }

    #[tokio::test]
    async fn send_file_stream_respects_cancel_flag_and_reports_progress() {
        use ed25519_dalek::SigningKey;
        use ciri_transport::{handshake_initiator, handshake_responder};
        use rand::rngs::OsRng;
        use tokio::net::TcpListener;

        let root = std::env::temp_dir().join(format!("lf-cancel-{}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        let src = root.join("payload.bin");
        fs::write(&src, vec![0xABu8; 128 * 1024]).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let k1 = SigningKey::generate(&mut OsRng);
        let k2 = SigningKey::generate(&mut OsRng);

        let srv = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ch = handshake_responder(tcp, &k1, None, Duration::from_secs(5))
                .await
                .unwrap();
            while ch.recv(Duration::from_millis(200)).await.is_ok() {}
        });

        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut ch = handshake_initiator(tcp, &k2, None, Duration::from_secs(5))
            .await
            .unwrap();

        let cancelled = AtomicBool::new(true);
        let err = send_file_stream_with_progress(
            &mut ch,
            1,
            &src,
            "payload.bin".into(),
            &cancelled,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("取消"));

        let active = AtomicBool::new(false);
        let mut last_sent = 0u64;
        let total = send_file_stream_with_progress(
            &mut ch,
            2,
            &src,
            "payload.bin".into(),
            &active,
            |sent, _, _| last_sent = sent,
        )
        .await
        .unwrap();
        assert_eq!(total, 128 * 1024);
        assert_eq!(last_sent, total);

        drop(ch);
        let _ = srv.await;
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cas_dedup_restores_identical_file_and_zstd_chunk_roundtrips() {
        let root = std::env::temp_dir().join(format!("zr-cas-zstd-{}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();

        // 1. Adaptive Zstd compression achieves huge savings on structured text/code payloads.
        let sample = "Zireael remote desktop zero-latency clipboard payload!\n".repeat(4096);
        let compressed = zstd::bulk::compress(sample.as_bytes(), 1).unwrap();
        assert!(compressed.len() * 10 < sample.len());
        let restored = decompress_zstd_chunk(&compressed, sample.len() as u32).unwrap();
        assert_eq!(restored, sample.as_bytes());

        // 2. CAS deduplication restores identical file with 0 network transfer.
        let src = root.join("orig.txt");
        fs::write(&src, sample.as_bytes()).unwrap();
        let (len, hash) = sha256_file(&src).unwrap();
        record_in_cas(&root, &src, &hash);

        let dst = root.join("restored").join("copy.txt");
        assert!(try_restore_from_cas(&root, &dst, len, &hash));
        assert_eq!(fs::read(&dst).unwrap(), sample.as_bytes());

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn encrypted_file_only_roundtrip_and_direction_denial() {
        use ed25519_dalek::SigningKey;
        use ciri_access::{
            evaluate_effective_permissions, AccessRequest, AccessStore, EvalContext, GrantRecord,
            GrantState, SceneKind, SessionMode,
        };
        use ciri_transport::{ed25519_fingerprint, ed25519_fingerprint_hex, handshake_initiator, handshake_responder};
        use rand::rngs::OsRng;
        use std::time::Duration;
        use tokio::net::{TcpListener, TcpStream};

        let base = std::env::temp_dir().join(format!("lf-e2e-file-{}", rand::random::<u64>()));
        let host_root = base.join("host_shared");
        let ctrl_dir = base.join("ctrl_local");
        fs::create_dir_all(&host_root).unwrap();
        fs::create_dir_all(&ctrl_dir).unwrap();
        let src_file = ctrl_dir.join("upload.txt");
        let payload = b"Zireael E2E encrypted FileOnly payload with SHA-256 check!";
        fs::write(&src_file, payload).unwrap();

        let host_key = SigningKey::generate(&mut OsRng);
        let ctrl_key = SigningKey::generate(&mut OsRng);
        let host_fp = ed25519_fingerprint(&host_key.verifying_key());
        let ctrl_fp = ed25519_fingerprint(&ctrl_key.verifying_key());
        let host_fp_hex = ed25519_fingerprint_hex(&host_key.verifying_key());
        let ctrl_fp_hex = ed25519_fingerprint_hex(&ctrl_key.verifying_key());

        let mut store = AccessStore::new();
        let scopes: BTreeSet<Capability> = [
            Capability::ViewDisplay("DP-1".into()),
            Capability::Input,
            Capability::FilesSend(host_root.display().to_string()),
            Capability::FilesReceive(host_root.display().to_string()),
        ]
        .into_iter()
        .collect();
        let grant = store.upsert_grant(
            GrantRecord {
                grant_id: "g-file".into(),
                controller_key_fp: ctrl_fp_hex.clone(),
                host_key_fp: host_fp_hex.clone(),
                target_os_user: "test".into(),
                scopes: scopes.clone(),
                allowed_scenes: [SceneKind::LanDirect].into_iter().collect(),
                created_at_ms: 1,
                expires_at_ms: None,
                state: GrantState::Active,
                policy_version: 0,
            },
            1,
        );
        let decision = evaluate_effective_permissions(
            &AccessRequest {
                requested: scopes.clone(),
                mode: SessionMode::FileOnly,
                scene: SceneKind::LanDirect,
                peer_verified: true,
                controller_key_fp: ctrl_fp_hex,
                host_key_fp: host_fp_hex,
                target_os_user: "test".into(),
                now_ms: 2,
            },
            &EvalContext {
                global_paused: false,
                current_policy_version: store.policy_version,
                local_policy_ceiling: scopes.clone(),
                os_capabilities: scopes.clone(),
                negotiated_capabilities: scopes,
                grant: Some(grant),
            },
        );
        // FileOnly must strip ViewDisplay and Input while preserving FilesSend/FilesReceive.
        assert!(!decision.allowed.contains(&Capability::Input));
        assert!(authorized_send_root(&decision).is_ok());
        assert!(authorized_receive_root(&decision).is_ok());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let wait = Duration::from_secs(5);
        let (server_res, client_res) = tokio::join!(
            async {
                let (tcp, _) = listener.accept().await.unwrap();
                handshake_responder(tcp, &host_key, Some(&ctrl_fp), wait).await
            },
            async {
                let tcp = TcpStream::connect(addr).await.unwrap();
                handshake_initiator(tcp, &ctrl_key, Some(&host_fp), wait).await
            }
        );
        let mut srv = server_res.unwrap();
        let mut cli = client_res.unwrap();

        let (send_res, recv_res) = tokio::join!(
            async {
                send_file_stream(&mut cli, 1, &src_file, "received.txt".into())
                    .await
                    .unwrap();
                let raw = cli.recv(wait).await.unwrap();
                SessionMessage::decode(&raw).unwrap()
            },
            async {
                let raw_begin = srv.recv(wait).await.unwrap();
                let SessionMessage::FileSendBegin {
                    transfer_id,
                    rel_path,
                    total_bytes,
                    sha256,
                } = SessionMessage::decode(&raw_begin).unwrap()
                else {
                    panic!("expected FileSendBegin");
                };
                let mut inc = IncomingFileTransfer::begin_whitelisted(
                    &decision,
                    transfer_id,
                    &rel_path,
                    total_bytes,
                    sha256,
                )
                .unwrap();
                let raw_chunk = srv.recv(wait).await.unwrap();
                let SessionMessage::FileChunk { offset, data, .. } =
                    SessionMessage::decode(&raw_chunk).unwrap()
                else {
                    panic!("expected FileChunk");
                };
                assert!(inc.push_chunk(offset, &data).unwrap());
                let ack = SessionMessage::FileTransferAck {
                    transfer_id,
                    ok: true,
                    detail: "verified".into(),
                };
                srv.send(&ack.encode().unwrap()).await.unwrap();
            }
        );
        let _ = recv_res;
        assert!(matches!(
            send_res,
            SessionMessage::FileTransferAck { ok: true, .. }
        ));
        assert_eq!(fs::read(host_root.join("received.txt")).unwrap(), payload);

        let _ = fs::remove_dir_all(&base);
    }
}
