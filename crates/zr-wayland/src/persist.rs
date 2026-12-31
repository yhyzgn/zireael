pub const PERSIST_MODE_PERSISTENT: u32 = 2;
pub const SCREENCAST_RESTORE_TOKEN_KEY: &str = "wayland-screencast-restore-token";
pub const REMOTE_DESKTOP_RESTORE_TOKEN_KEY: &str = "wayland-remote-desktop-restore-token";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalPersistTarget {
    /// Read-only viewing via `org.freedesktop.portal.ScreenCast` (v4+: SelectSources).
    ScreenCast,
    /// Interactive control via `org.freedesktop.portal.RemoteDesktop` (v2+: SelectDevices).
    RemoteDesktop,
}

impl PortalPersistTarget {
    pub const fn storage_key(self) -> &'static str {
        match self {
            Self::ScreenCast => SCREENCAST_RESTORE_TOKEN_KEY,
            Self::RemoteDesktop => REMOTE_DESKTOP_RESTORE_TOKEN_KEY,
        }
    }

    pub const fn supports_restore_token(self, version: u32) -> bool {
        match self {
            Self::ScreenCast => version >= 4,
            Self::RemoteDesktop => version >= 2,
        }
    }

    pub const fn persist_method(self) -> &'static str {
        match self {
            Self::ScreenCast => "SelectSources",
            Self::RemoteDesktop => "SelectDevices",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalStage {
    CreateSession,
    SelectDevices,
    SelectSources,
    Start,
    OpenPipeWireRemote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalFailureKind {
    UserDeclined,
    InteractionEnded,
    PortalError,
    TransportError,
    Timeout,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreTokenUpdate {
    Save(String),
    Clear,
    Unchanged,
}

pub fn resolve_restore_token(stored: &str, allow_persist: bool, version: u32, target: PortalPersistTarget) -> Option<String> {
    if allow_persist && target.supports_restore_token(version) && !stored.is_empty() {
        Some(stored.to_owned())
    } else {
        None
    }
}

pub fn next_restore_token_after_start(
    sent_token: bool,
    returned_token: Option<&str>,
) -> RestoreTokenUpdate {
    if let Some(token) = returned_token.filter(|t| !t.is_empty()) {
        RestoreTokenUpdate::Save(token.to_owned())
    } else if sent_token {
        RestoreTokenUpdate::Clear
    } else {
        RestoreTokenUpdate::Unchanged
    }
}

pub fn should_clear_restore_token_on_error(sent_token: bool, kind: PortalFailureKind) -> bool {
    sent_token
        && matches!(
            kind,
            PortalFailureKind::UserDeclined
                | PortalFailureKind::InteractionEnded
                | PortalFailureKind::PortalError
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_screencast_and_remote_desktop_keys_and_methods() {
        assert_ne!(
            PortalPersistTarget::ScreenCast.storage_key(),
            PortalPersistTarget::RemoteDesktop.storage_key()
        );
        assert_eq!(
            PortalPersistTarget::ScreenCast.persist_method(),
            "SelectSources"
        );
        assert_eq!(
            PortalPersistTarget::RemoteDesktop.persist_method(),
            "SelectDevices"
        );
        assert!(!PortalPersistTarget::ScreenCast.supports_restore_token(3));
        assert!(PortalPersistTarget::ScreenCast.supports_restore_token(4));
        assert!(!PortalPersistTarget::RemoteDesktop.supports_restore_token(1));
        assert!(PortalPersistTarget::RemoteDesktop.supports_restore_token(2));
    }

    #[test]
    fn enforces_single_use_rotation_and_safe_failure_handling() {
        assert_eq!(
            resolve_restore_token("t1", true, 2, PortalPersistTarget::RemoteDesktop),
            Some("t1".into())
        );
        assert_eq!(
            resolve_restore_token("t1", false, 2, PortalPersistTarget::RemoteDesktop),
            None
        );
        assert_eq!(
            next_restore_token_after_start(true, Some("t2")),
            RestoreTokenUpdate::Save("t2".into())
        );
        assert_eq!(
            next_restore_token_after_start(true, None),
            RestoreTokenUpdate::Clear
        );
        assert_eq!(
            next_restore_token_after_start(false, None),
            RestoreTokenUpdate::Unchanged
        );
        assert!(should_clear_restore_token_on_error(
            true,
            PortalFailureKind::UserDeclined
        ));
        assert!(!should_clear_restore_token_on_error(
            true,
            PortalFailureKind::TransportError
        ));
        assert!(!should_clear_restore_token_on_error(
            false,
            PortalFailureKind::UserDeclined
        ));
    }
}
