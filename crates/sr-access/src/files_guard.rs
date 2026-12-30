use std::fs;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use crate::capability::Capability;
use crate::policy::AccessDecision;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FileGuardError {
    #[error("path contains disallowed segment or traversal: {0}")]
    PathTraversal(String),
    #[error("whitelist root does not exist or is unreadable: {0}")]
    InvalidRoot(String),
    #[error("resolved path escapes whitelist root")]
    EscapesRoot,
    #[error("direction not authorized by active policy")]
    DirectionDenied,
}

/// Validates and resolves `rel_path` strictly inside canonical `root`.
/// Rejects absolute paths, `..`, NUL bytes, Windows prefixes, and symlink escapes outside `root`.
pub fn resolve_whitelisted_path(root: &Path, rel_path: &str) -> Result<PathBuf, FileGuardError> {
    if rel_path.contains('\0') {
        return Err(FileGuardError::PathTraversal("nul byte".into()));
    }
    let canonical_root = fs::canonicalize(root)
        .map_err(|_| FileGuardError::InvalidRoot(root.display().to_string()))?;
    if !canonical_root.is_dir() {
        return Err(FileGuardError::InvalidRoot(root.display().to_string()));
    }

    let trimmed = rel_path.trim().trim_start_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(canonical_root);
    }

    let rel = Path::new(trimmed);
    let mut clean_parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => clean_parts.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FileGuardError::PathTraversal(rel_path.to_owned()));
            }
        }
    }

    let mut target = canonical_root.clone();
    for part in clean_parts {
        target.push(part);
    }

    // If the full target exists, canonicalize it; otherwise canonicalize its nearest existing ancestor
    // so new file uploads cannot write through a symlink pointing outside `canonical_root`.
    if target.exists() {
        let resolved = fs::canonicalize(&target).map_err(|_| FileGuardError::EscapesRoot)?;
        if !resolved.starts_with(&canonical_root) {
            return Err(FileGuardError::EscapesRoot);
        }
        Ok(resolved)
    } else {
        let mut ancestor = target.parent();
        let mut resolved_parent = None;
        while let Some(p) = ancestor {
            if p.exists() {
                resolved_parent = Some(fs::canonicalize(p).map_err(|_| FileGuardError::EscapesRoot)?);
                break;
            }
            ancestor = p.parent();
        }
        let Some(rp) = resolved_parent else {
            return Err(FileGuardError::EscapesRoot);
        };
        if !rp.starts_with(&canonical_root) {
            return Err(FileGuardError::EscapesRoot);
        }
        Ok(target)
    }
}

/// Returns the authorized whitelist root for controller->host uploads (`Capability::FilesSend`).
pub fn authorized_send_root(decision: &AccessDecision) -> Result<PathBuf, FileGuardError> {
    decision
        .allowed
        .iter()
        .find_map(|c| match c {
            Capability::FilesSend(p) if !p.trim().is_empty() => Some(PathBuf::from(p)),
            _ => None,
        })
        .ok_or(FileGuardError::DirectionDenied)
}

/// Returns the authorized whitelist root for host->controller downloads (`Capability::FilesReceive`).
pub fn authorized_receive_root(decision: &AccessDecision) -> Result<PathBuf, FileGuardError> {
    decision
        .allowed
        .iter()
        .find_map(|c| match c {
            Capability::FilesReceive(p) if !p.trim().is_empty() => Some(PathBuf::from(p)),
            _ => None,
        })
        .ok_or(FileGuardError::DirectionDenied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use crate::capability::ReasonCode;

    #[test]
    fn resolves_valid_nested_paths_and_blocks_traversal() {
        let root = std::env::temp_dir().join(format!("lf-fguard-{}", std::process::id()));
        let sub = root.join("docs");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("hello.txt");
        fs::write(&file, b"ok").unwrap();

        let ok = resolve_whitelisted_path(&root, "docs/hello.txt").unwrap();
        assert_eq!(ok, fs::canonicalize(&file).unwrap());
        assert_eq!(
            resolve_whitelisted_path(&root, "").unwrap(),
            fs::canonicalize(&root).unwrap()
        );
        // New upload target inside existing subdir is permitted.
        let new_file = resolve_whitelisted_path(&root, "docs/new-upload.bin").unwrap();
        assert!(new_file.ends_with("docs/new-upload.bin"));

        assert!(matches!(
            resolve_whitelisted_path(&root, "../etc/passwd"),
            Err(FileGuardError::PathTraversal(_))
        ));
        assert!(matches!(
            resolve_whitelisted_path(&root, "docs/../../etc/passwd"),
            Err(FileGuardError::PathTraversal(_))
        ));
        assert!(matches!(
            resolve_whitelisted_path(&root, "bad\0name"),
            Err(FileGuardError::PathTraversal(_))
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn blocks_symlink_escape_outside_whitelist() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("lf-fguard-sym-{}", std::process::id()));
        let root = base.join("shared");
        let outside = base.join("secret");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("top.txt"), b"secret").unwrap();
        let link = root.join("escape");
        let _ = fs::remove_file(&link);
        symlink(&outside, &link).unwrap();

        assert_eq!(
            resolve_whitelisted_path(&root, "escape/top.txt"),
            Err(FileGuardError::EscapesRoot)
        );
        assert_eq!(
            resolve_whitelisted_path(&root, "escape/new.txt"),
            Err(FileGuardError::EscapesRoot)
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn enforces_independent_send_and_receive_directions() {
        let mut allowed = BTreeSet::new();
        allowed.insert(Capability::FilesReceive("/tmp/shared".into()));
        let decision = AccessDecision {
            allowed,
            denied: Vec::new(),
            policy_version: 1,
            grant_id: Some("g1".into()),
            expires_at_ms: None,
            reason: ReasonCode::Ok,
        };
        assert!(authorized_receive_root(&decision).is_ok());
        assert_eq!(
            authorized_send_root(&decision),
            Err(FileGuardError::DirectionDenied)
        );
    }
}
