use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::io::Write;
#[cfg(target_os = "linux")]
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use anyhow::Context;
use sha2::{Digest, Sha256};

pub const CLIPBOARD_STAGING_SUBDIR: &str = ".zr-clip";
pub const MAX_CLIPBOARD_AUTO_FILES: usize = 64;
/// Files/folders <= 8 MiB are speculatively pre-staged on Ctrl+C for 0ms paste latency.
pub const SPECULATIVE_AUTO_SYNC_BYTES: u64 = 8 * 1024 * 1024;
/// Larger files/folders up to 16 GiB send a 200-byte lazy offer and stream ONLY on Ctrl+V.
pub const MAX_CLIPBOARD_OFFER_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ClipboardBatchPlan {
    pub items: Vec<(PathBuf, String)>,
    pub total_bytes: u64,
    pub summary: String,
    pub is_speculative: bool,
}

pub fn local_clipboard_staging_root() -> PathBuf {
    crate::storage::state_dir().join("clipboard-staging")
}

/// Removes staged clipboard batch directories older than `max_age`.
pub fn cleanup_stale_staging_dirs(staging_parent: &Path, max_age: Duration) {
    let Ok(entries) = fs::read_dir(staging_parent) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or(Duration::ZERO);
        if age >= max_age {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// Percent-decodes a `file://` URI path into a UTF-8 `PathBuf`.
#[cfg(any(target_os = "linux", test))]
fn percent_decode_path(encoded: &str) -> Option<PathBuf> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

/// Percent-encodes a local filesystem path into a `file://` URI.
#[cfg(any(target_os = "linux", test))]
fn percent_encode_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 16);
    out.push_str("file://");
    for &b in raw.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Parses an RFC 2483 `text/uri-list` payload into local filesystem paths.
#[cfg(any(target_os = "linux", test))]
pub fn parse_uri_list(raw: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let rest = if let Some(r) = trimmed.strip_prefix("file://localhost") {
            r
        } else if let Some(r) = trimmed.strip_prefix("file://") {
            r
        } else {
            continue;
        };
        if let Some(p) = percent_decode_path(rest) {
            paths.push(p);
        }
    }
    paths
}

/// Formats local filesystem paths into an RFC 2483 `text/uri-list` payload.
#[cfg(any(target_os = "linux", test))]
pub fn format_uri_list(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in paths {
        out.push_str(&percent_encode_file_uri(p));
        out.push_str("\r\n");
    }
    out
}

/// Reads copied file paths from the OS clipboard if the clipboard currently holds a file list.
/// Returns `Ok(Vec::new())` if the clipboard holds plain text, images, or is empty.
pub fn read_system_clipboard_files_blocking() -> Result<Vec<PathBuf>> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(types) = Command::new("wl-paste").arg("--list-types").output() {
            if types.status.success() {
                let list = String::from_utf8_lossy(&types.stdout);
                if list.lines().any(|l| l.trim() == "text/uri-list") {
                    if let Ok(out) = Command::new("wl-paste")
                        .args(["--type", "text/uri-list"])
                        .output()
                    {
                        if out.status.success() {
                            return Ok(parse_uri_list(&String::from_utf8_lossy(&out.stdout)));
                        }
                    }
                }
                return Ok(Vec::new());
            }
        }
        if let Ok(targets) = Command::new("xclip")
            .args(["-o", "-selection", "clipboard", "-t", "TARGETS"])
            .output()
        {
            if targets.status.success() {
                let list = String::from_utf8_lossy(&targets.stdout);
                if list.lines().any(|l| l.trim() == "text/uri-list") {
                    let out = Command::new("xclip")
                        .args(["-o", "-selection", "clipboard", "-t", "text/uri-list"])
                        .output()
                        .context("xclip read text/uri-list failed")?;
                    if out.status.success() {
                        return Ok(parse_uri_list(&String::from_utf8_lossy(&out.stdout)));
                    }
                }
            }
        }
        Ok(Vec::new())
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
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                 $files = Get-Clipboard -Format FileDropList; \
                 if ($files) { $files | ForEach-Object { $_.FullName } }",
            ])
            .output()
            .context("Windows FileDropList read failed")?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        let paths = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect();
        Ok(paths)
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args([
                "-e",
                "try\nset u to the clipboard as «class furl»\nreturn POSIX path of u\non error\nreturn \"\"\nend try",
            ])
            .output()
            .context("macOS clipboard file read failed")?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        let paths = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect();
        Ok(paths)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Ok(Vec::new())
    }
}

/// Publishes local file paths into the OS file clipboard so the user can press `Ctrl+V` / `Cmd+V`
/// directly in any native file manager, desktop, or application.
pub fn write_system_clipboard_files_blocking(paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let uri_list = format_uri_list(paths);
        if let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", "text/uri-list"])
            .stdin(Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(uri_list.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
        let mut child = Command::new("xclip")
            .args(["-i", "-selection", "clipboard", "-t", "text/uri-list"])
            .stdin(Stdio::piped())
            .spawn()
            .context("write file clipboard requires wl-copy or xclip")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(uri_list.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("xclip write text/uri-list failed");
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let quoted: Vec<String> = paths
            .iter()
            .map(|p| format!("'{}'", p.to_string_lossy().replace('\'', "''")))
            .collect();
        let script = format!("Set-Clipboard -Path @({})", quoted.join(", "));
        let mut cmd = Command::new("powershell");
        let out = crate::host_control::hide_windows_console(&mut cmd)
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .output()
            .context("Windows Set-Clipboard -Path failed")?;
        if !out.status.success() {
            bail!(
                "Windows Set-Clipboard -Path failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let first = &paths[0];
        let escaped = first.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("set the clipboard to POSIX file \"{escaped}\"");
        let out = Command::new("osascript")
            .args(["-e", &script])
            .output()
            .context("macOS osascript file clipboard write failed")?;
        if !out.status.success() {
            bail!("macOS clipboard file write failed");
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = paths;
        bail!("file clipboard write is not supported on this OS")
    }
}

/// Expands copied file/folder paths into a `ClipboardBatchPlan` (supporting multi-GB lazy offers
/// and <= 8 MiB speculative zero-latency pre-staging). Skips symlinks for safety.
pub fn plan_clipboard_batch(sources: &[PathBuf], batch_id: u64) -> Result<ClipboardBatchPlan> {
    let mut out = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut first_label = String::new();

    for src in sources {
        let Ok(meta) = fs::symlink_metadata(src) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(base_name) = src.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if base_name.is_empty() || base_name.contains('/') || base_name.contains('\\') {
            continue;
        }
        if first_label.is_empty() {
            first_label = base_name.to_owned();
        }
        if meta.is_file() {
            total_bytes = total_bytes.saturating_add(meta.len());
            if total_bytes > MAX_CLIPBOARD_OFFER_TOTAL_BYTES {
                bail!("剪贴板文件总大小超过上限 (16 GB)");
            }
            if out.len() >= MAX_CLIPBOARD_AUTO_FILES {
                bail!("剪贴板文件数量超过单批上限 ({MAX_CLIPBOARD_AUTO_FILES})");
            }
            let rel = format!("{CLIPBOARD_STAGING_SUBDIR}/{batch_id}/{base_name}");
            out.push((src.clone(), rel));
        } else if meta.is_dir() {
            collect_dir_recursive(
                src,
                &format!("{CLIPBOARD_STAGING_SUBDIR}/{batch_id}/{base_name}"),
                &mut out,
                &mut total_bytes,
            )?;
        }
    }

    let size_mb = total_bytes as f64 / (1024.0 * 1024.0);
    let summary = if out.len() <= 1 {
        format!("{first_label} ({size_mb:.1} MB)")
    } else {
        format!("{first_label} 等 {} 个文件 ({size_mb:.1} MB)", out.len())
    };
    Ok(ClipboardBatchPlan {
        is_speculative: total_bytes <= SPECULATIVE_AUTO_SYNC_BYTES,
        items: out,
        total_bytes,
        summary,
    })
}

#[cfg(test)]
pub fn collect_clipboard_batch_files(
    sources: &[PathBuf],
    batch_id: u64,
) -> Result<Vec<(PathBuf, String)>> {
    Ok(plan_clipboard_batch(sources, batch_id)?.items)
}

fn collect_dir_recursive(
    dir: &Path,
    rel_prefix: &str,
    out: &mut Vec<(PathBuf, String)>,
    total_bytes: &mut u64,
) -> Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            continue;
        }
        let rel = format!("{rel_prefix}/{name}");
        if meta.is_file() {
            *total_bytes = total_bytes.saturating_add(meta.len());
            if *total_bytes > MAX_CLIPBOARD_OFFER_TOTAL_BYTES {
                bail!("剪贴板文件夹总大小超过上限 (16 GB)");
            }
            if out.len() >= MAX_CLIPBOARD_AUTO_FILES {
                bail!("剪贴板文件数量超过单批上限 ({MAX_CLIPBOARD_AUTO_FILES})");
            }
            out.push((path, rel));
        } else if meta.is_dir() {
            collect_dir_recursive(&path, &rel, out, total_bytes)?;
        }
    }
    Ok(())
}

/// Resolves the top-level file/folder entries for a committed clipboard batch inside `root`.
/// Preserves copied folders as single top-level entries so pasting recreates the folder intact.
pub fn resolve_batch_clipboard_targets(
    root: &Path,
    batch_id: u64,
    rel_paths: &[String],
) -> Result<Vec<PathBuf>> {
    let prefix = format!("{CLIPBOARD_STAGING_SUBDIR}/{batch_id}/");
    let mut top_names: Vec<String> = Vec::new();
    for rel in rel_paths {
        let Some(rest) = rel.strip_prefix(&prefix) else {
            bail!("clipboard batch path outside batch prefix: {rel}");
        };
        let resolved = ciri_access::resolve_whitelisted_path(root, rel)
            .map_err(|e| anyhow::anyhow!("invalid clipboard staged path {rel}: {e}"))?;
        if !resolved.is_file() {
            bail!("staged clipboard file missing: {rel}");
        }
        if let Some(first_comp) = rest.split('/').next().filter(|s| !s.is_empty()) {
            let entry = first_comp.to_owned();
            if !top_names.contains(&entry) {
                top_names.push(entry);
            }
        }
    }
    let batch_dir = root.join(CLIPBOARD_STAGING_SUBDIR).join(batch_id.to_string());
    let mut targets = Vec::with_capacity(top_names.len());
    for name in top_names {
        let p = batch_dir.join(name);
        if p.exists() {
            targets.push(p);
        }
    }
    Ok(targets)
}

/// Loop-proof file clipboard change detector using SHA-256 digests over `(path, size, mtime)`.
#[derive(Default)]
pub struct ClipboardFileSyncTracker {
    last_hash: Option<[u8; 32]>,
}

impl ClipboardFileSyncTracker {
    fn digest(paths: &[PathBuf]) -> Option<[u8; 32]> {
        if paths.is_empty() {
            return None;
        }
        let mut hasher = Sha256::new();
        let mut valid_count = 0usize;
        for p in paths {
            let Ok(meta) = fs::symlink_metadata(p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let canon = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            hasher.update(canon.to_string_lossy().as_bytes());
            hasher.update(b"\0");
            hasher.update(meta.len().to_le_bytes());
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map_or(0u128, |d| d.as_nanos());
            hasher.update(mtime_ns.to_le_bytes());
            valid_count += 1;
        }
        if valid_count == 0 {
            return None;
        }
        Some(hasher.finalize().into())
    }

    pub fn observe_local(&mut self, paths: &[PathBuf]) -> bool {
        let Some(hash) = Self::digest(paths) else {
            return false;
        };
        if self.last_hash == Some(hash) {
            return false;
        }
        self.last_hash = Some(hash);
        true
    }

    pub fn record_remote(&mut self, paths: &[PathBuf]) {
        if let Some(hash) = Self::digest(paths) {
            self.last_hash = Some(hash);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_list_roundtrips_spaces_and_chinese_filenames() {
        let paths = vec![
            PathBuf::from("/home/neo/Documents/飞燕 测试 报告.pdf"),
            PathBuf::from("/tmp/hello world/a#1.png"),
        ];
        let encoded = format_uri_list(&paths);
        assert!(encoded.contains("file:///home/neo/Documents/"));
        assert!(encoded.contains("%20"));
        assert!(encoded.contains("%23"));
        let decoded = parse_uri_list(&format!("# comment line\r\n{encoded}\r\n"));
        assert_eq!(decoded, paths);
    }

    #[test]
    fn clipboard_file_tracker_deduplicates_and_prevents_echo() {
        let dir = std::env::temp_dir().join(format!("zr-cfile-track-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("doc.txt");
        let f2 = dir.join("img.png");
        fs::write(&f1, b"hello").unwrap();
        fs::write(&f2, b"world").unwrap();

        let mut tracker = ClipboardFileSyncTracker::default();
        assert!(!tracker.observe_local(&[]));
        assert!(tracker.observe_local(std::slice::from_ref(&f1)));
        assert!(!tracker.observe_local(std::slice::from_ref(&f1)));

        tracker.record_remote(std::slice::from_ref(&f2));
        assert!(!tracker.observe_local(std::slice::from_ref(&f2)));

        assert!(tracker.observe_local(&[f1.clone(), f2.clone()]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_clipboard_batch_files_expands_files_and_dirs() {
        let dir = std::env::temp_dir().join(format!("zr-cfile-batch-{}", rand::random::<u64>()));
        let sub = dir.join("folder");
        fs::create_dir_all(&sub).unwrap();
        let f1 = dir.join("root.txt");
        let f2 = sub.join("nested.bin");
        fs::write(&f1, b"abc").unwrap();
        fs::write(&f2, b"12345").unwrap();

        let items = collect_clipboard_batch_files(&[f1.clone(), sub.clone()], 42).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().any(|(_, rel)| rel == ".zr-clip/42/root.txt"));
        assert!(items
            .iter()
            .any(|(_, rel)| rel == ".zr-clip/42/folder/nested.bin"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_batch_clipboard_targets_preserves_folders_and_blocks_traversal() {
        let root = std::env::temp_dir().join(format!("zr-cfile-resolve-{}", rand::random::<u64>()));
        let batch_dir = root.join(".zr-clip").join("7");
        fs::create_dir_all(batch_dir.join("my_folder")).unwrap();
        fs::write(batch_dir.join("hello.txt"), b"hi").unwrap();
        fs::write(batch_dir.join("my_folder").join("a.bin"), b"123").unwrap();
        fs::write(batch_dir.join("my_folder").join("b.bin"), b"456").unwrap();

        let rels = vec![
            ".zr-clip/7/hello.txt".to_owned(),
            ".zr-clip/7/my_folder/a.bin".to_owned(),
            ".zr-clip/7/my_folder/b.bin".to_owned(),
        ];
        let targets = resolve_batch_clipboard_targets(&root, 7, &rels).unwrap();
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&batch_dir.join("hello.txt")));
        assert!(targets.contains(&batch_dir.join("my_folder")));

        // Traversal outside batch or root must fail closed.
        assert!(resolve_batch_clipboard_targets(
            &root,
            7,
            &[".zr-clip/7/../../etc/passwd".to_owned()]
        )
        .is_err());
        assert!(resolve_batch_clipboard_targets(
            &root,
            7,
            &[".zr-clip/8/hello.txt".to_owned()]
        )
        .is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
