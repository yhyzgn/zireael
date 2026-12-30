pub mod auth;
pub mod capability;
pub mod files_guard;
pub mod policy;

pub use auth::{
    format_device_id, generate_device_id, generate_temp_password, normalize_device_id,
    AuthAttemptGuard, AuthMatchedKind, AuthReject, FixedPasswordHash, MIN_FIXED_PASSWORD_LEN,
};

pub use capability::{
    Actor, Capability, CapabilityState, CapabilityStatus, Direction, HostReadinessSnapshot,
    ReasonCode, UnattendedCell, UnattendedMatrix, UnattendedScenario,
};
pub use files_guard::{
    authorized_receive_root, authorized_send_root, resolve_whitelisted_path, FileGuardError,
};
pub use policy::{
    evaluate_effective_permissions, mode_ceiling, AccessDecision, AccessError, AccessRequest,
    AccessStore, AuditEvent, EvalContext, GrantRecord, GrantState, SceneKind, SessionMode,
};
