use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::persist::{PortalPersistTarget, RestoreTokenUpdate};

#[derive(Debug, Error)]
pub enum TokenStoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalTokenStore {
    pub screencast_restore_token: Option<String>,
    pub remote_desktop_restore_token: Option<String>,
}

impl PortalTokenStore {
    pub fn default_path() -> PathBuf {
        if let Ok(state_home) = std::env::var("XDG_STATE_HOME") {
            if !state_home.is_empty() {
                return PathBuf::from(state_home)
                    .join("starrift")
                    .join("portal-tokens.json");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("starrift")
                .join("portal-tokens.json");
        }
        PathBuf::from("starrift-portal-tokens.json")
    }

    pub fn load(path: &Path) -> Result<Self, TokenStoreError> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), TokenStoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(self)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&data)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn get(&self, target: PortalPersistTarget) -> Option<&str> {
        match target {
            PortalPersistTarget::ScreenCast => self.screencast_restore_token.as_deref(),
            PortalPersistTarget::RemoteDesktop => self.remote_desktop_restore_token.as_deref(),
        }
        .filter(|s| !s.is_empty())
    }

    pub fn apply(&mut self, target: PortalPersistTarget, update: RestoreTokenUpdate) {
        let slot = match target {
            PortalPersistTarget::ScreenCast => &mut self.screencast_restore_token,
            PortalPersistTarget::RemoteDesktop => &mut self.remote_desktop_restore_token,
        };
        match update {
            RestoreTokenUpdate::Save(token) if !token.is_empty() => *slot = Some(token),
            RestoreTokenUpdate::Save(_) | RestoreTokenUpdate::Clear => *slot = None,
            RestoreTokenUpdate::Unchanged => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn token_store_keeps_interfaces_isolated_and_writes_0600() {
        let mut store = PortalTokenStore::default();
        store.apply(
            PortalPersistTarget::RemoteDesktop,
            RestoreTokenUpdate::Save("rdp-secret-1".into()),
        );
        store.apply(
            PortalPersistTarget::ScreenCast,
            RestoreTokenUpdate::Save("sc-secret-1".into()),
        );
        assert_eq!(store.get(PortalPersistTarget::RemoteDesktop), Some("rdp-secret-1"));
        assert_eq!(store.get(PortalPersistTarget::ScreenCast), Some("sc-secret-1"));

        // Clearing RemoteDesktop must never affect ScreenCast.
        store.apply(PortalPersistTarget::RemoteDesktop, RestoreTokenUpdate::Clear);
        assert_eq!(store.get(PortalPersistTarget::RemoteDesktop), None);
        assert_eq!(store.get(PortalPersistTarget::ScreenCast), Some("sc-secret-1"));

        let path = std::env::temp_dir().join(format!(
            "sr-wayland-tokens-{}.json",
            rand::random::<u64>()
        ));
        store.save_atomic(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let reloaded = PortalTokenStore::load(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(reloaded, store);
    }
}
