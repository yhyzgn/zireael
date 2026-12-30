use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use sr_access::{AccessStore, GrantState};

pub fn default_policy_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|s| !s.is_empty()))
        {
            return PathBuf::from(base)
                .join("starrift")
                .join("access-policy.json");
        }
        if let Some(home) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
            return PathBuf::from(home)
                .join(".starrift")
                .join("access-policy.json");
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
                    .join("access-policy.json");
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
    base.join("starrift").join("access-policy.json")
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Loads the persisted access policy, returning a fresh default store only when
/// the file does not exist yet. Corrupted or unreadable files fail closed.
pub fn load_or_init_policy(path: &Path) -> Result<AccessStore> {
    if !path.exists() {
        return Ok(AccessStore::new());
    }
    AccessStore::load(path).with_context(|| format!("load access policy {}", path.display()))
}

pub fn policy_status_json(path: &Path, store: &AccessStore) -> serde_json::Value {
    serde_json::json!({
        "file": path,
        "global_paused": store.global_paused,
        "policy_version": store.policy_version,
        "grants": store.grants.iter().map(|g| serde_json::json!({
            "grant_id": g.grant_id,
            "controller_key_fp": g.controller_key_fp,
            "state": format!("{:?}", g.state),
            "policy_version": g.policy_version,
            "expires_at_ms": g.expires_at_ms,
        })).collect::<Vec<_>>(),
        "audit_log_count": store.audit_log.len(),
    })
}

pub fn run_policy_status(file: Option<PathBuf>) -> Result<()> {
    let path = file.unwrap_or_else(default_policy_path);
    let store = load_or_init_policy(&path)?;
    println!("{}", serde_json::to_string_pretty(&policy_status_json(&path, &store))?);
    Ok(())
}

pub fn run_policy_pause(file: Option<PathBuf>, paused: bool) -> Result<()> {
    let path = file.unwrap_or_else(default_policy_path);
    let mut store = load_or_init_policy(&path)?;
    let now = now_epoch_ms();
    if paused {
        store.pause_all(now);
    } else {
        store.resume_all(now);
    }
    store.save_atomic(&path)?;
    println!("{}", serde_json::to_string_pretty(&policy_status_json(&path, &store))?);
    Ok(())
}

pub fn run_policy_revoke(
    file: Option<PathBuf>,
    peer_fp: Option<String>,
    all: bool,
) -> Result<()> {
    let path = file.unwrap_or_else(default_policy_path);
    let mut store = load_or_init_policy(&path)?;
    let now = now_epoch_ms();
    if all {
        store.revoke_all(now);
    } else if let Some(fp) = peer_fp {
        let needle = fp.trim().to_ascii_lowercase();
        if needle.is_empty() {
            bail!("--peer-fp must not be empty");
        }
        let matching_ids: Vec<String> = store
            .grants
            .iter()
            .filter(|g| g.controller_key_fp.eq_ignore_ascii_case(&needle))
            .map(|g| g.grant_id.clone())
            .collect();
        if matching_ids.is_empty() {
            // Persist an explicit revoked grant so even a peer that has not connected yet is blocked.
            let id = format!("revoked-{}", &needle[..needle.len().min(12)]);
            store.upsert_grant(
                sr_access::GrantRecord {
                    grant_id: id,
                    controller_key_fp: needle,
                    host_key_fp: String::new(),
                    target_os_user: String::new(),
                    scopes: Default::default(),
                    allowed_scenes: Default::default(),
                    created_at_ms: now,
                    expires_at_ms: None,
                    state: GrantState::Revoked,
                    policy_version: 0,
                },
                now,
            );
        } else {
            for id in matching_ids {
                store.revoke_grant(&id, now)?;
            }
        }
    } else {
        bail!("specify either --peer-fp <hex> or --all");
    }
    store.save_atomic(&path)?;
    println!("{}", serde_json::to_string_pretty(&policy_status_json(&path, &store))?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_resume_and_revoke_persist_atomically() {
        let path = std::env::temp_dir().join(format!("lf-policy-cmd-{}.json", rand::random::<u64>()));
        let s0 = load_or_init_policy(&path).unwrap();
        assert!(!s0.global_paused);

        run_policy_pause(Some(path.clone()), true).unwrap();
        let s1 = load_or_init_policy(&path).unwrap();
        assert!(s1.global_paused);
        let v1 = s1.policy_version;

        run_policy_pause(Some(path.clone()), false).unwrap();
        let s2 = load_or_init_policy(&path).unwrap();
        assert!(!s2.global_paused);
        assert!(s2.policy_version > v1);

        let fp = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        run_policy_revoke(Some(path.clone()), Some(fp.into()), false).unwrap();
        let s3 = load_or_init_policy(&path).unwrap();
        assert!(s3
            .grants
            .iter()
            .any(|g| g.controller_key_fp == fp && g.state == GrantState::Revoked));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupted_policy_file_fails_closed() {
        let path = std::env::temp_dir().join(format!("lf-policy-bad-{}.json", rand::random::<u64>()));
        std::fs::write(&path, b"{not json").unwrap();
        let res = load_or_init_policy(&path);
        let _ = std::fs::remove_file(&path);
        assert!(res.is_err());
    }
}
