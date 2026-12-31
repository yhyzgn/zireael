use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Capability {
    ViewDisplay(String),
    Input,
    ClipboardRead,
    ClipboardWrite,
    FilesSend(String),
    FilesReceive(String),
    SystemAudio,
    Microphone,
    LockScreen,
    Record,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    ControllerToHost,
    HostToController,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CapabilityState {
    Unchecked,
    NeedsUserAction,
    WaitingSystem,
    NeedsRestart,
    Verified,
    Denied,
    Unsupported,
    Revoked,
    Available,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Actor {
    HostUser,
    ControllerUser,
    System,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReasonCode {
    Ok,
    NotProbed,
    PortalMissing,
    PortalVersionInsufficient,
    PortalUserDeclined,
    PortalTokenMissing,
    PortalTokenExpired,
    PortalTokenValid,
    HostPolicyPaused,
    GrantMissing,
    GrantRevoked,
    GrantExpired,
    IdentityMismatch,
    UserSessionMismatch,
    ViewRequiredForInput,
    ScopeNotGranted,
    PolicyVersionStale,
    ModeCeilingExceeded,
    UnverifiedIdentity,
    PlatformUnsupported,
    RegisteredOnlyNotControllable,
    StoreError,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityStatus {
    pub capability: Capability,
    pub direction: Direction,
    pub state: CapabilityState,
    pub reason: ReasonCode,
    pub actor: Actor,
    pub next_action: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UnattendedScenario {
    CurrentSession,
    LockScreen,
    SleepWake,
    AppRestart,
    RebootPreLogin,
    RebootPostLogin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnattendedCell {
    pub scenario: UnattendedScenario,
    pub state: CapabilityState,
    pub reason: ReasonCode,
    pub verified_at_ms: Option<u64>,
    pub environment: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnattendedMatrix {
    pub cells: Vec<UnattendedCell>,
}

impl UnattendedMatrix {
    pub fn unverified_default() -> Self {
        let scenarios = [
            UnattendedScenario::CurrentSession,
            UnattendedScenario::LockScreen,
            UnattendedScenario::SleepWake,
            UnattendedScenario::AppRestart,
            UnattendedScenario::RebootPreLogin,
            UnattendedScenario::RebootPostLogin,
        ];
        Self {
            cells: scenarios
                .into_iter()
                .map(|scenario| UnattendedCell {
                    scenario,
                    state: CapabilityState::Unchecked,
                    reason: ReasonCode::NotProbed,
                    verified_at_ms: None,
                    environment: String::new(),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostReadinessSnapshot {
    pub process_running: bool,
    pub relay_registered: bool,
    pub can_view_now: bool,
    pub can_input_now: bool,
    pub can_lock_screen_now: bool,
    pub global_paused: bool,
    pub capabilities: Vec<CapabilityStatus>,
    pub unattended: UnattendedMatrix,
}

impl HostReadinessSnapshot {
    pub fn is_controllable_now(&self) -> bool {
        !self.global_paused && self.can_view_now && self.can_input_now
    }

    pub fn summary_reason(&self) -> ReasonCode {
        if self.global_paused {
            ReasonCode::HostPolicyPaused
        } else if self.is_controllable_now() {
            ReasonCode::Ok
        } else if self.relay_registered && !self.can_view_now {
            ReasonCode::RegisteredOnlyNotControllable
        } else if self.can_view_now && !self.can_input_now {
            self.capabilities
                .iter()
                .find(|c| c.capability == Capability::Input)
                .map(|c| c.reason)
                .unwrap_or(ReasonCode::NotProbed)
        } else {
            ReasonCode::NotProbed
        }
    }
}
