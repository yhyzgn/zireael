use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::capability::{Capability, ReasonCode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionMode {
    TemporaryAssist,
    PersonalUnattended,
    FileOnly,
    OfflineLan,
    LegacyCompat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SceneKind {
    CurrentSession,
    LockedScreen,
    PostReboot,
    LanDirect,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantState {
    Active,
    Paused,
    Revoked,
    Expired,
    IdentityChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRecord {
    pub grant_id: String,
    pub controller_key_fp: String,
    pub host_key_fp: String,
    pub target_os_user: String,
    pub scopes: BTreeSet<Capability>,
    pub allowed_scenes: BTreeSet<SceneKind>,
    pub created_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub state: GrantState,
    pub policy_version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessRequest {
    pub requested: BTreeSet<Capability>,
    pub mode: SessionMode,
    pub scene: SceneKind,
    pub peer_verified: bool,
    pub controller_key_fp: String,
    pub host_key_fp: String,
    pub target_os_user: String,
    pub now_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalContext {
    pub global_paused: bool,
    pub current_policy_version: u64,
    pub local_policy_ceiling: BTreeSet<Capability>,
    pub os_capabilities: BTreeSet<Capability>,
    pub negotiated_capabilities: BTreeSet<Capability>,
    pub grant: Option<GrantRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessDecision {
    pub allowed: BTreeSet<Capability>,
    pub denied: Vec<(Capability, ReasonCode)>,
    pub policy_version: u64,
    pub grant_id: Option<String>,
    pub expires_at_ms: Option<u64>,
    pub reason: ReasonCode,
}

impl AccessDecision {
    fn deny_all(req: &AccessRequest, policy_version: u64, reason: ReasonCode) -> Self {
        Self {
            allowed: BTreeSet::new(),
            denied: req.requested.iter().cloned().map(|c| (c, reason)).collect(),
            policy_version,
            grant_id: None,
            expires_at_ms: None,
            reason,
        }
    }
}

pub fn mode_ceiling(mode: SessionMode, requested: &BTreeSet<Capability>) -> BTreeSet<Capability> {
    match mode {
        SessionMode::FileOnly => requested
            .iter()
            .filter(|c| matches!(c, Capability::FilesSend(_) | Capability::FilesReceive(_)))
            .cloned()
            .collect(),
        SessionMode::LegacyCompat => requested
            .iter()
            .filter(|c| !matches!(c, Capability::LockScreen | Capability::Record))
            .cloned()
            .collect(),
        SessionMode::TemporaryAssist
        | SessionMode::PersonalUnattended
        | SessionMode::OfflineLan => requested.clone(),
    }
}

pub fn evaluate_effective_permissions(req: &AccessRequest, ctx: &EvalContext) -> AccessDecision {
    if !req.peer_verified {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::UnverifiedIdentity,
        );
    }
    if ctx.global_paused {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::HostPolicyPaused,
        );
    }
    let Some(grant) = &ctx.grant else {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::GrantMissing,
        );
    };
    if grant.state == GrantState::Revoked {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::GrantRevoked,
        );
    }
    if grant.state == GrantState::Paused {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::HostPolicyPaused,
        );
    }
    if grant.state == GrantState::IdentityChanged
        || grant.controller_key_fp != req.controller_key_fp
        || grant.host_key_fp != req.host_key_fp
    {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::IdentityMismatch,
        );
    }
    if grant.target_os_user != req.target_os_user {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::UserSessionMismatch,
        );
    }
    if grant.state == GrantState::Expired
        || grant
            .expires_at_ms
            .is_some_and(|exp| req.now_ms >= exp)
    {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::GrantExpired,
        );
    }
    if grant.policy_version != ctx.current_policy_version {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::PolicyVersionStale,
        );
    }
    if !grant.allowed_scenes.contains(&req.scene) {
        return AccessDecision::deny_all(
            req,
            ctx.current_policy_version,
            ReasonCode::ScopeNotGranted,
        );
    }

    let ceiling = mode_ceiling(req.mode, &req.requested);
    let mut allowed = BTreeSet::new();
    let mut denied = Vec::new();

    for cap in &req.requested {
        if !ceiling.contains(cap) {
            denied.push((cap.clone(), ReasonCode::ModeCeilingExceeded));
        } else if !ctx.local_policy_ceiling.contains(cap) || !grant.scopes.contains(cap) {
            denied.push((cap.clone(), ReasonCode::ScopeNotGranted));
        } else if !ctx.os_capabilities.contains(cap) {
            denied.push((cap.clone(), ReasonCode::PlatformUnsupported));
        } else if !ctx.negotiated_capabilities.contains(cap) {
            denied.push((cap.clone(), ReasonCode::ScopeNotGranted));
        } else {
            allowed.insert(cap.clone());
        }
    }

    // Input requires view permission on at least one display; never allow blind remote injection.
    let has_view = allowed
        .iter()
        .any(|c| matches!(c, Capability::ViewDisplay(_)));
    if allowed.contains(&Capability::Input) && !has_view {
        allowed.remove(&Capability::Input);
        denied.push((Capability::Input, ReasonCode::ViewRequiredForInput));
    }

    let reason = if allowed.is_empty() {
        denied
            .first()
            .map(|(_, r)| *r)
            .unwrap_or(ReasonCode::ScopeNotGranted)
    } else {
        ReasonCode::Ok
    };

    AccessDecision {
        allowed,
        denied,
        policy_version: ctx.current_policy_version,
        grant_id: Some(grant.grant_id.clone()),
        expires_at_ms: grant.expires_at_ms,
        reason,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub timestamp_ms: u64,
    pub peer_fp_prefix: String,
    pub policy_version: u64,
    pub action: String,
    pub reason: ReasonCode,
}

#[derive(Debug, Error)]
pub enum AccessError {
    #[error("grant not found: {0}")]
    GrantNotFound(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccessStore {
    pub global_paused: bool,
    pub policy_version: u64,
    pub grants: Vec<GrantRecord>,
    pub audit_log: Vec<AuditEvent>,
}

const MAX_AUDIT_EVENTS: usize = 512;

impl AccessStore {
    pub fn new() -> Self {
        Self {
            global_paused: false,
            policy_version: 1,
            grants: Vec::new(),
            audit_log: Vec::new(),
        }
    }

    fn bump_version(&mut self) {
        self.policy_version = self.policy_version.saturating_add(1);
    }

    fn record_audit(&mut self, ts_ms: u64, peer_fp: &str, action: &str, reason: ReasonCode) {
        let prefix: String = peer_fp.chars().take(12).collect();
        if self.audit_log.len() >= MAX_AUDIT_EVENTS {
            self.audit_log.remove(0);
        }
        self.audit_log.push(AuditEvent {
            timestamp_ms: ts_ms,
            peer_fp_prefix: prefix,
            policy_version: self.policy_version,
            action: action.to_owned(),
            reason,
        });
    }

    pub fn upsert_grant(&mut self, mut grant: GrantRecord, now_ms: u64) -> GrantRecord {
        self.bump_version();
        grant.policy_version = self.policy_version;
        let peer_fp = grant.controller_key_fp.clone();
        if let Some(existing) = self
            .grants
            .iter_mut()
            .find(|g| g.grant_id == grant.grant_id)
        {
            *existing = grant.clone();
        } else {
            self.grants.push(grant.clone());
        }
        self.record_audit(now_ms, &peer_fp, "grant_upsert", ReasonCode::Ok);
        grant
    }

    pub fn pause_all(&mut self, now_ms: u64) {
        self.global_paused = true;
        self.bump_version();
        self.record_audit(now_ms, "local", "pause_all", ReasonCode::HostPolicyPaused);
    }

    pub fn resume_all(&mut self, now_ms: u64) {
        self.global_paused = false;
        self.bump_version();
        self.record_audit(now_ms, "local", "resume_all", ReasonCode::Ok);
    }

    pub fn revoke_grant(&mut self, grant_id: &str, now_ms: u64) -> Result<(), AccessError> {
        let Some(grant) = self.grants.iter_mut().find(|g| g.grant_id == grant_id) else {
            return Err(AccessError::GrantNotFound(grant_id.to_owned()));
        };
        grant.state = GrantState::Revoked;
        let peer_fp = grant.controller_key_fp.clone();
        self.bump_version();
        self.record_audit(now_ms, &peer_fp, "grant_revoke", ReasonCode::GrantRevoked);
        Ok(())
    }

    pub fn revoke_all(&mut self, now_ms: u64) {
        for grant in &mut self.grants {
            grant.state = GrantState::Revoked;
        }
        self.bump_version();
        self.record_audit(now_ms, "local", "revoke_all", ReasonCode::GrantRevoked);
    }

    pub fn is_decision_still_valid(&self, decision: &AccessDecision, now_ms: u64) -> bool {
        if self.global_paused || decision.policy_version != self.policy_version {
            return false;
        }
        if decision.expires_at_ms.is_some_and(|exp| now_ms >= exp) {
            return false;
        }
        let Some(grant_id) = &decision.grant_id else {
            return false;
        };
        self.grants
            .iter()
            .find(|g| &g.grant_id == grant_id)
            .is_some_and(|g| {
                g.state == GrantState::Active
                    && g.policy_version == decision.policy_version
                    && g.expires_at_ms.is_none_or(|exp| now_ms < exp)
            })
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), AccessError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        let bytes = serde_json::to_vec_pretty(self)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts.open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, AccessError> {
        let bytes = fs::read(path)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(caps: &[Capability]) -> BTreeSet<Capability> {
        caps.iter().cloned().collect()
    }

    fn base_store_and_grant() -> (AccessStore, GrantRecord) {
        let mut store = AccessStore::new();
        let grant = store.upsert_grant(
            GrantRecord {
                grant_id: "g-1".into(),
                controller_key_fp: "ctrl-ed25519-fp".into(),
                host_key_fp: "host-ed25519-fp".into(),
                target_os_user: "neo".into(),
                scopes: set(&[
                    Capability::ViewDisplay("DP-1".into()),
                    Capability::Input,
                    Capability::LockScreen,
                    Capability::FilesSend("/tmp/shared".into()),
                ]),
                allowed_scenes: [SceneKind::CurrentSession, SceneKind::Relay]
                    .into_iter()
                    .collect(),
                created_at_ms: 1_000,
                expires_at_ms: Some(10_000),
                state: GrantState::Active,
                policy_version: 0,
            },
            1_000,
        );
        (store, grant)
    }

    fn base_req(caps: &[Capability], now_ms: u64) -> AccessRequest {
        AccessRequest {
            requested: set(caps),
            mode: SessionMode::PersonalUnattended,
            scene: SceneKind::CurrentSession,
            peer_verified: true,
            controller_key_fp: "ctrl-ed25519-fp".into(),
            host_key_fp: "host-ed25519-fp".into(),
            target_os_user: "neo".into(),
            now_ms,
        }
    }

    #[test]
    fn intersection_grants_allowed_subset_and_drops_input_without_view() {
        let (store, grant) = base_store_and_grant();
        let all_caps = set(&[
            Capability::ViewDisplay("DP-1".into()),
            Capability::Input,
            Capability::LockScreen,
            Capability::FilesSend("/tmp/shared".into()),
        ]);
        let ctx = EvalContext {
            global_paused: false,
            current_policy_version: store.policy_version,
            local_policy_ceiling: all_caps.clone(),
            os_capabilities: all_caps.clone(),
            negotiated_capabilities: all_caps,
            grant: Some(grant),
        };

        let ok = evaluate_effective_permissions(
            &base_req(&[Capability::ViewDisplay("DP-1".into()), Capability::Input], 2_000),
            &ctx,
        );
        assert_eq!(ok.reason, ReasonCode::Ok);
        assert!(ok.allowed.contains(&Capability::Input));
        assert!(store.is_decision_still_valid(&ok, 2_500));

        // Input alone without view permission must be denied.
        let blind = evaluate_effective_permissions(&base_req(&[Capability::Input], 2_000), &ctx);
        assert!(!blind.allowed.contains(&Capability::Input));
        assert_eq!(blind.reason, ReasonCode::ViewRequiredForInput);
    }

    #[test]
    fn file_only_mode_works_independently_and_strips_screen_input() {
        let (store, grant) = base_store_and_grant();
        let all_caps = grant.scopes.clone();
        let ctx = EvalContext {
            global_paused: false,
            current_policy_version: store.policy_version,
            local_policy_ceiling: all_caps.clone(),
            os_capabilities: all_caps.clone(),
            negotiated_capabilities: all_caps,
            grant: Some(grant),
        };
        let mut req = base_req(
            &[
                Capability::ViewDisplay("DP-1".into()),
                Capability::Input,
                Capability::FilesSend("/tmp/shared".into()),
            ],
            2_000,
        );
        req.mode = SessionMode::FileOnly;

        let d = evaluate_effective_permissions(&req, &ctx);
        assert_eq!(d.allowed, set(&[Capability::FilesSend("/tmp/shared".into())]));
        assert_eq!(d.denied.len(), 2);
    }

    #[test]
    fn revoke_pause_expiry_and_identity_change_fail_closed() {
        let (mut store, grant) = base_store_and_grant();
        let all_caps = grant.scopes.clone();
        let ctx = EvalContext {
            global_paused: false,
            current_policy_version: store.policy_version,
            local_policy_ceiling: all_caps.clone(),
            os_capabilities: all_caps.clone(),
            negotiated_capabilities: all_caps.clone(),
            grant: Some(grant.clone()),
        };

        let decision = evaluate_effective_permissions(
            &base_req(&[Capability::ViewDisplay("DP-1".into()), Capability::Input], 2_000),
            &ctx,
        );
        assert!(store.is_decision_still_valid(&decision, 2_000));

        // Expired decision is invalid.
        assert!(!store.is_decision_still_valid(&decision, 10_000));

        // Revoke immediately invalidates existing decisions and rejects late callbacks.
        store.revoke_grant("g-1", 3_000).unwrap();
        assert!(!store.is_decision_still_valid(&decision, 3_000));

        // Identity mismatch fails closed.
        let mut bad_id = base_req(&[Capability::ViewDisplay("DP-1".into())], 2_000);
        bad_id.controller_key_fp = "evil-fp".into();
        let bad = evaluate_effective_permissions(&bad_id, &ctx);
        assert!(bad.allowed.is_empty());
        assert_eq!(bad.reason, ReasonCode::IdentityMismatch);

        // User session mismatch fails closed.
        let mut bad_user = base_req(&[Capability::ViewDisplay("DP-1".into())], 2_000);
        bad_user.target_os_user = "other-user".into();
        let bad = evaluate_effective_permissions(&bad_user, &ctx);
        assert!(bad.allowed.is_empty());
        assert_eq!(bad.reason, ReasonCode::UserSessionMismatch);

        // Global pause survives atomic persist/reload.
        store.pause_all(4_000);
        let tmp_dir = std::env::temp_dir().join("sr-access-test-store.json");
        store.save_atomic(&tmp_dir).unwrap();
        let reloaded = AccessStore::load(&tmp_dir).unwrap();
        let _ = std::fs::remove_file(&tmp_dir);
        assert!(reloaded.global_paused);
        assert_eq!(reloaded.grants[0].state, GrantState::Revoked);
    }

    #[test]
    fn unverified_peer_is_always_denied() {
        let (store, grant) = base_store_and_grant();
        let all_caps = grant.scopes.clone();
        let ctx = EvalContext {
            global_paused: false,
            current_policy_version: store.policy_version,
            local_policy_ceiling: all_caps.clone(),
            os_capabilities: all_caps.clone(),
            negotiated_capabilities: all_caps,
            grant: Some(grant),
        };
        let mut req = base_req(&[Capability::ViewDisplay("DP-1".into())], 2_000);
        req.peer_verified = false;
        let d = evaluate_effective_permissions(&req, &ctx);
        assert!(d.allowed.is_empty());
        assert_eq!(d.reason, ReasonCode::UnverifiedIdentity);
    }
}
