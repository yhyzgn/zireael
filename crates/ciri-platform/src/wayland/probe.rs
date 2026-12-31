use ciri_access::{Actor, Capability, CapabilityState, CapabilityStatus, Direction, ReasonCode};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zbus::zvariant::OwnedValue;
use zbus::Connection;

use super::persist::PortalPersistTarget;

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";

#[derive(Debug, Error)]
pub enum PortalProbeError {
    #[error("dbus error: {0}")]
    Dbus(#[from] zbus::Error),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalProbe {
    pub session_type: String,
    pub desktop: String,
    pub screencast_version: Option<u32>,
    pub screencast_available_source_types: Option<u32>,
    pub screencast_available_cursor_modes: Option<u32>,
    pub remote_desktop_version: Option<u32>,
    pub remote_desktop_available_device_types: Option<u32>,
    pub screencast_supports_persist: bool,
    pub remote_desktop_supports_persist: bool,
}

async fn get_u32_prop(conn: &Connection, iface: &str, prop: &str) -> Option<u32> {
    let reply = conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(PROPERTIES_IFACE),
            "Get",
            &(iface, prop),
        )
        .await
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    u32::try_from(value).ok()
}

/// Strictly read-only portal capability probe. Never opens a user consent dialog.
pub async fn probe_portal_readonly() -> Result<PortalProbe, PortalProbeError> {
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();

    let conn = Connection::session().await?;
    let screencast_version = get_u32_prop(&conn, SCREENCAST_IFACE, "version").await;
    let screencast_available_source_types =
        get_u32_prop(&conn, SCREENCAST_IFACE, "AvailableSourceTypes").await;
    let screencast_available_cursor_modes =
        get_u32_prop(&conn, SCREENCAST_IFACE, "AvailableCursorModes").await;
    let remote_desktop_version = get_u32_prop(&conn, REMOTE_DESKTOP_IFACE, "version").await;
    let remote_desktop_available_device_types =
        get_u32_prop(&conn, REMOTE_DESKTOP_IFACE, "AvailableDeviceTypes").await;

    let screencast_supports_persist = screencast_version
        .is_some_and(|v| PortalPersistTarget::ScreenCast.supports_restore_token(v));
    let remote_desktop_supports_persist = remote_desktop_version
        .is_some_and(|v| PortalPersistTarget::RemoteDesktop.supports_restore_token(v));

    Ok(PortalProbe {
        session_type,
        desktop,
        screencast_version,
        screencast_available_source_types,
        screencast_available_cursor_modes,
        remote_desktop_version,
        remote_desktop_available_device_types,
        screencast_supports_persist,
        remote_desktop_supports_persist,
    })
}

pub fn to_capability_statuses(probe: &PortalProbe, has_rdp_token: bool) -> Vec<CapabilityStatus> {
    let view = match probe.screencast_version {
        None => CapabilityStatus {
            capability: Capability::ViewDisplay("default".into()),
            direction: Direction::HostToController,
            state: CapabilityState::Unsupported,
            reason: ReasonCode::PortalMissing,
            actor: Actor::System,
            next_action: "安装并启用 xdg-desktop-portal 与对应桌面后端".into(),
        },
        Some(v) if !PortalPersistTarget::ScreenCast.supports_restore_token(v) => CapabilityStatus {
            capability: Capability::ViewDisplay("default".into()),
            direction: Direction::HostToController,
            state: CapabilityState::NeedsUserAction,
            reason: ReasonCode::PortalVersionInsufficient,
            actor: Actor::HostUser,
            next_action: "当前 ScreenCast 版本不支持持久恢复，每次连接需本机选择屏幕".into(),
        },
        Some(_) => CapabilityStatus {
            capability: Capability::ViewDisplay("default".into()),
            direction: Direction::HostToController,
            state: CapabilityState::NeedsUserAction,
            reason: ReasonCode::PortalTokenMissing,
            actor: Actor::HostUser,
            next_action: "接口支持 ScreenCast 恢复，首次需本机主人发起并批准屏幕共享".into(),
        },
    };

    let input = match probe.remote_desktop_version {
        None => CapabilityStatus {
            capability: Capability::Input,
            direction: Direction::ControllerToHost,
            state: CapabilityState::Unsupported,
            reason: ReasonCode::PortalMissing,
            actor: Actor::System,
            next_action: "当前会话无 RemoteDesktop Portal，暂仅可尝试只读查看".into(),
        },
        Some(v) if !PortalPersistTarget::RemoteDesktop.supports_restore_token(v) => {
            CapabilityStatus {
                capability: Capability::Input,
                direction: Direction::ControllerToHost,
                state: CapabilityState::NeedsUserAction,
                reason: ReasonCode::PortalVersionInsufficient,
                actor: Actor::HostUser,
                next_action: "RemoteDesktop v1 不支持 restore_token，重连需现场重新确认".into(),
            }
        }
        Some(_) if has_rdp_token => CapabilityStatus {
            capability: Capability::Input,
            direction: Direction::ControllerToHost,
            state: CapabilityState::Verified,
            reason: ReasonCode::PortalTokenValid,
            actor: Actor::None,
            next_action: "已存在 RemoteDesktop 恢复令牌，实际重连时需验证有效性".into(),
        },
        Some(_) => CapabilityStatus {
            capability: Capability::Input,
            direction: Direction::ControllerToHost,
            state: CapabilityState::NeedsUserAction,
            reason: ReasonCode::PortalTokenMissing,
            actor: Actor::HostUser,
            next_action: "接口支持 RemoteDesktop v2 恢复，首次需本机主人批准输入权限".into(),
        },
    };

    vec![view, input]
}
