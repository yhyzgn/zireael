use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;

pub fn default_identity_path(role: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|s| !s.is_empty()))
        {
            return PathBuf::from(base)
                .join("starrift")
                .join(format!("{role}-identity.key"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
            return PathBuf::from(home)
                .join(".starrift")
                .join(format!("{role}-identity.key"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if std::env::var_os("XDG_STATE_HOME").is_none() {
            if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("StarRift")
                    .join(format!("{role}-identity.key"));
            }
        }
    }
    let base = std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".local").join("state"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("starrift").join(format!("{role}-identity.key"))
}

pub fn load_or_create_identity(path: &Path) -> Result<SigningKey> {
    match fs::read(path) {
        Ok(bytes) => {
            let raw: [u8; 32] = bytes
                .as_slice()
                .try_into()
                .context("identity key file must be 32 raw Ed25519 secret bytes")?;
            Ok(SigningKey::from_bytes(&raw))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            let key = SigningKey::generate(&mut OsRng);
            let tmp = path.with_extension("key.tmp");
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            opts.mode(0o600);
            let mut file = opts.open(&tmp)?;
            file.write_all(&key.to_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, path)?;
            Ok(key)
        }
        Err(err) => Err(err.into()),
    }
}

pub fn parse_fingerprint_hex(s: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(s.trim()).context("invalid hex fingerprint")?;
    bytes
        .as_slice()
        .try_into()
        .context("fingerprint must be 32 bytes (64 hex chars)")
}
