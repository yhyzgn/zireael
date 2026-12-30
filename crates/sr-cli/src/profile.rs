use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::identity::parse_fingerprint_hex;

/// Non-secret connection profile suitable for one-click LAN import on Windows or Linux.
/// Contains zero private keys, passwords, or restore tokens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub name: String,
    pub hbbs: String,
    pub relay: String,
    pub relay_key: String,
    pub peer_id: String,
    pub peer_fp: String,
    #[serde(default)]
    pub direct: Option<String>,
}

impl ConnectionProfile {
    pub fn validate(&self) -> Result<()> {
        if self.hbbs.trim().is_empty() || self.relay.trim().is_empty() {
            bail!("profile hbbs and relay addresses must not be empty");
        }
        if self.relay_key.trim().is_empty() {
            bail!("profile relay_key must not be empty");
        }
        if self.peer_id.trim().is_empty() {
            bail!("profile peer_id must not be empty");
        }
        let _ = parse_fingerprint_hex(&self.peer_fp)?;
        Ok(())
    }

    pub fn default_path() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Some(base) = std::env::var_os("LOCALAPPDATA")
                .filter(|s| !s.is_empty())
                .or_else(|| std::env::var_os("APPDATA").filter(|s| !s.is_empty()))
            {
                return PathBuf::from(base).join("starrift").join("profile.json");
            }
            if let Some(home) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
                return PathBuf::from(home).join(".starrift").join("profile.json");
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
                        .join("profile.json");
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
        base.join("starrift").join("profile.json")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| format!("read profile {}", path.display()))?;
        let profile: Self =
            serde_json::from_slice(&bytes).with_context(|| "parse profile json")?;
        profile.validate()?;
        Ok(profile)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(self)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts.open(&tmp)?;
        file.write_all(&data)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_roundtrips_profile() {
        let p = ConnectionProfile {
            name: "LAN Host".into(),
            hbbs: "172.16.103.126:21116".into(),
            relay: "172.16.103.126:21117".into(),
            relay_key: "RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=".into(),
            peer_id: "sr-fedora-host".into(),
            peer_fp: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            direct: Some("172.16.103.126:21199".into()),
        };
        let path = std::env::temp_dir().join(format!("lf-profile-{}.json", rand::random::<u64>()));
        p.save_atomic(&path).unwrap();
        let loaded = ConnectionProfile::load(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(loaded, p);
    }

    #[test]
    fn rejects_invalid_fingerprint() {
        let bad = ConnectionProfile {
            name: "Bad".into(),
            hbbs: "172.16.103.126:21116".into(),
            relay: "172.16.103.126:21117".into(),
            relay_key: "key".into(),
            peer_id: "peer".into(),
            peer_fp: "not-hex".into(),
            direct: None,
        };
        assert!(bad.validate().is_err());
    }
}
