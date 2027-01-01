use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures_lite::StreamExt;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::time::timeout;
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream};

use super::persist::{
    next_restore_token_after_start, resolve_restore_token, should_clear_restore_token_on_error,
    PortalFailureKind, PortalPersistTarget, PortalStage, RestoreTokenUpdate,
    PERSIST_MODE_PERSISTENT,
};
use super::probe::probe_portal_readonly;
use super::store::{PortalTokenStore, TokenStoreError};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";
const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";

const DEVICE_TYPE_ALL: u32 = 7; // keyboard (1) | pointer (2) | touchscreen (4)
const SOURCE_TYPE_MONITOR: u32 = 1;
const CURSOR_MODE_HIDDEN: u32 = 1;
const CURSOR_MODE_EMBEDDED: u32 = 2;

#[derive(Debug, Error)]
pub enum PortalSessionError {
    #[error("portal interface unavailable for {0:?}")]
    PortalMissing(PortalPersistTarget),
    #[error("portal stage {stage:?} failed ({kind:?}): {detail}")]
    StageFailed {
        stage: PortalStage,
        kind: PortalFailureKind,
        detail: String,
    },
    #[error("token store error: {0}")]
    Store(#[from] TokenStoreError),
    #[error("dbus error: {0}")]
    Dbus(#[from] zbus::Error),
    #[error("zvariant error: {0}")]
    Variant(#[from] zbus::zvariant::Error),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalStreamInfo {
    pub node_id: u32,
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
    pub source_type: Option<u32>,
    pub mapping_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenAction {
    Saved,
    Rotated,
    Cleared,
    Unchanged,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalSessionReport {
    pub mode: String,
    pub portal_version: u32,
    pub persist_supported: bool,
    pub sent_restore_token: bool,
    pub received_restore_token: bool,
    pub token_action: TokenAction,
    pub granted_devices: Option<u32>,
    pub streams: Vec<PortalStreamInfo>,
    pub pipewire_fd_valid: bool,
    pub stage_timings_ms: HashMap<String, u128>,
    pub total_ms: u128,
}

pub struct PortalSessionOptions {
    pub target: PortalPersistTarget,
    pub token_file: PathBuf,
    pub allow_persist: bool,
    pub allow_multiple: bool,
    pub response_timeout: Duration,
}

pub struct ActivePortalSession {
    conn: Connection,
    session_handle: OwnedObjectPath,
    pub pipewire_fd: OwnedFd,
    pub report: PortalSessionReport,
    closed: bool,
}

impl ActivePortalSession {
    pub fn input_controller(&self) -> super::input::PortalInputController {
        super::input::PortalInputController::new(self.conn.clone(), self.session_handle.clone())
    }

    pub async fn close(mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self
                .conn
                .call_method(
                    Some(PORTAL_DEST),
                    &self.session_handle,
                    Some(SESSION_IFACE),
                    "Close",
                    &(),
                )
                .await;
        }
    }
}

fn fresh_token(prefix: &str) -> String {
    format!("{prefix}_{:x}", rand::random::<u64>())
}

fn request_object_path(conn: &Connection, handle_token: &str) -> Result<OwnedObjectPath, zbus::Error> {
    let unique = conn
        .unique_name()
        .map(|n| n.as_str().trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let path = format!("/org/freedesktop/portal/desktop/request/{unique}/{handle_token}");
    OwnedObjectPath::try_from(path).map_err(|e| zbus::Error::Failure(e.to_string()))
}

fn failure_from_code(code: u32) -> PortalFailureKind {
    match code {
        1 => PortalFailureKind::UserDeclined,
        2 => PortalFailureKind::InteractionEnded,
        _ => PortalFailureKind::PortalError,
    }
}

async fn call_portal_request(
    conn: &Connection,
    stage: PortalStage,
    iface: &str,
    method: &str,
    handle_token: &str,
    wait_timeout: Duration,
    session_handle: Option<&OwnedObjectPath>,
    parent_window: Option<&str>,
    options: HashMap<&str, Value<'_>>,
) -> Result<HashMap<String, OwnedValue>, PortalSessionError> {
    let req_path = request_object_path(conn, handle_token)?;
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(PORTAL_DEST)?
        .interface(REQUEST_IFACE)?
        .member("Response")?
        .path(req_path.as_ref())?
        .build();
    let mut stream = MessageStream::for_match_rule(rule, conn, Some(1)).await?;

    let call_res = match (session_handle, parent_window) {
        (None, None) => {
            conn.call_method(Some(PORTAL_DEST), PORTAL_PATH, Some(iface), method, &(options,))
                .await
        }
        (Some(sh), None) => {
            conn.call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(iface),
                method,
                &(sh, options),
            )
            .await
        }
        (Some(sh), Some(pw)) => {
            conn.call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(iface),
                method,
                &(sh, pw, options),
            )
            .await
        }
        (None, Some(_)) => {
            return Err(PortalSessionError::StageFailed {
                stage,
                kind: PortalFailureKind::TransportError,
                detail: "invalid portal call signature".into(),
            });
        }
    };

    if let Err(err) = call_res {
        return Err(PortalSessionError::StageFailed {
            stage,
            kind: PortalFailureKind::TransportError,
            detail: err.to_string(),
        });
    }

    let msg_opt = timeout(wait_timeout, stream.next()).await.map_err(|_| {
        PortalSessionError::StageFailed {
            stage,
            kind: PortalFailureKind::Timeout,
            detail: format!("timed out after {}s", wait_timeout.as_secs()),
        }
    })?;

    let Some(msg_res) = msg_opt else {
        return Err(PortalSessionError::StageFailed {
            stage,
            kind: PortalFailureKind::TransportError,
            detail: "dbus response stream closed".into(),
        });
    };
    let msg = msg_res?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize()?;
    if code != 0 {
        return Err(PortalSessionError::StageFailed {
            stage,
            kind: failure_from_code(code),
            detail: format!("portal response code {code}"),
        });
    }
    Ok(results)
}

fn parse_streams(results: &HashMap<String, OwnedValue>) -> Vec<PortalStreamInfo> {
    let Some(val) = results.get("streams") else {
        return Vec::new();
    };
    let Ok(raw): Result<Vec<(u32, HashMap<String, OwnedValue>)>, _> =
        val.try_clone().and_then(|v| v.try_into())
    else {
        return Vec::new();
    };
    raw.into_iter()
        .map(|(node_id, props)| {
            let position = props
                .get("position")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| <(i32, i32)>::try_from(v).ok());
            let size = props
                .get("size")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| <(i32, i32)>::try_from(v).ok());
            let source_type = props
                .get("source_type")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| u32::try_from(v).ok());
            let mapping_id = props
                .get("mapping_id")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| String::try_from(v).ok());
            PortalStreamInfo {
                node_id,
                position,
                size,
                source_type,
                mapping_id,
            }
        })
        .collect()
}

fn token_action_from_update(
    allow_persist: bool,
    sent_token: bool,
    update: &RestoreTokenUpdate,
) -> TokenAction {
    if !allow_persist {
        return TokenAction::Disabled;
    }
    match update {
        RestoreTokenUpdate::Save(_) if sent_token => TokenAction::Rotated,
        RestoreTokenUpdate::Save(_) => TokenAction::Saved,
        RestoreTokenUpdate::Clear => TokenAction::Cleared,
        RestoreTokenUpdate::Unchanged => TokenAction::Unchanged,
    }
}

async fn close_session_best_effort(conn: &Connection, session_handle: &OwnedObjectPath) {
    let _ = conn
        .call_method(
            Some(PORTAL_DEST),
            session_handle,
            Some(SESSION_IFACE),
            "Close",
            &(),
        )
        .await;
}

pub async fn open_portal_session(
    opts: PortalSessionOptions,
) -> Result<ActivePortalSession, PortalSessionError> {
    let started = Instant::now();
    let mut stage_timings_ms = HashMap::new();

    let probe = probe_portal_readonly()
        .await
        .map_err(|e| PortalSessionError::StageFailed {
            stage: PortalStage::CreateSession,
            kind: PortalFailureKind::TransportError,
            detail: e.to_string(),
        })?;

    let portal_version = match opts.target {
        PortalPersistTarget::ScreenCast => probe.screencast_version,
        PortalPersistTarget::RemoteDesktop => probe.remote_desktop_version,
    }
    .ok_or(PortalSessionError::PortalMissing(opts.target))?;

    let persist_supported = opts.target.supports_restore_token(portal_version);
    let mut token_store = if opts.allow_persist {
        PortalTokenStore::load(&opts.token_file)?
    } else {
        PortalTokenStore::default()
    };
    let stored_token = token_store.get(opts.target).unwrap_or_default();
    let token_to_send = resolve_restore_token(
        stored_token,
        opts.allow_persist,
        portal_version,
        opts.target,
    );
    let sent_restore_token = token_to_send.is_some();

    let conn = Connection::session().await?;
    let iface = match opts.target {
        PortalPersistTarget::ScreenCast => SCREENCAST_IFACE,
        PortalPersistTarget::RemoteDesktop => REMOTE_DESKTOP_IFACE,
    };

    // 1. CreateSession
    let t = Instant::now();
    let create_handle = fresh_token("lf_cs");
    let session_handle_token = fresh_token("lf_ses");
    let mut create_opts = HashMap::new();
    create_opts.insert("handle_token", Value::from(create_handle.as_str()));
    create_opts.insert(
        "session_handle_token",
        Value::from(session_handle_token.as_str()),
    );
    let create_res = call_portal_request(
        &conn,
        PortalStage::CreateSession,
        iface,
        "CreateSession",
        &create_handle,
        opts.response_timeout,
        None,
        None,
        create_opts,
    )
    .await?;
    stage_timings_ms.insert("create_session".into(), t.elapsed().as_millis());

    let session_handle_str: String = create_res
        .get("session_handle")
        .ok_or_else(|| PortalSessionError::StageFailed {
            stage: PortalStage::CreateSession,
            kind: PortalFailureKind::PortalError,
            detail: "missing session_handle in CreateSession response".into(),
        })?
        .try_clone()?
        .try_into()?;
    let session_handle = OwnedObjectPath::try_from(session_handle_str)?;

    let run = async {
        // 2. For RemoteDesktop, SelectDevices carries persist_mode & restore_token (NEVER SelectSources).
        if opts.target == PortalPersistTarget::RemoteDesktop {
            let t = Instant::now();
            let handle = fresh_token("lf_sd");
            let mut dev_opts = HashMap::new();
            dev_opts.insert("handle_token", Value::from(handle.as_str()));
            dev_opts.insert("types", Value::from(DEVICE_TYPE_ALL));
            if opts.allow_persist && persist_supported {
                dev_opts.insert("persist_mode", Value::from(PERSIST_MODE_PERSISTENT));
                if let Some(ref tok) = token_to_send {
                    dev_opts.insert("restore_token", Value::from(tok.as_str()));
                }
            }
            let _ = call_portal_request(
                &conn,
                PortalStage::SelectDevices,
                REMOTE_DESKTOP_IFACE,
                "SelectDevices",
                &handle,
                opts.response_timeout,
                Some(&session_handle),
                None,
                dev_opts,
            )
            .await?;
            stage_timings_ms.insert("select_devices".into(), t.elapsed().as_millis());
        }

        // 3. SelectSources: allow multi-monitor selection in BOTH RemoteDesktop and ScreenCast.
        // persist_mode & restore_token are ONLY passed here in ScreenCast mode (RemoteDesktop puts
        // them on SelectDevices).
        let t = Instant::now();
        let src_handle = fresh_token("lf_ss");
        let mut src_opts = HashMap::new();
        src_opts.insert("handle_token", Value::from(src_handle.as_str()));
        src_opts.insert("types", Value::from(SOURCE_TYPE_MONITOR));
        src_opts.insert("multiple", Value::from(opts.allow_multiple));
        if probe
            .screencast_available_cursor_modes
            .is_some_and(|m| (m & CURSOR_MODE_EMBEDDED) != 0)
        {
            // Embed the remote host cursor in the video stream so controllers see the exact
            // remote cursor shape while hiding their own local OS cursor over the video stage.
            src_opts.insert("cursor_mode", Value::from(CURSOR_MODE_EMBEDDED));
        } else if probe
            .screencast_available_cursor_modes
            .is_some_and(|m| (m & CURSOR_MODE_HIDDEN) != 0)
        {
            src_opts.insert("cursor_mode", Value::from(CURSOR_MODE_HIDDEN));
        }
        if opts.target == PortalPersistTarget::ScreenCast
            && opts.allow_persist
            && persist_supported
        {
            src_opts.insert("persist_mode", Value::from(PERSIST_MODE_PERSISTENT));
            if let Some(ref tok) = token_to_send {
                src_opts.insert("restore_token", Value::from(tok.as_str()));
            }
        }
        let _ = call_portal_request(
            &conn,
            PortalStage::SelectSources,
            SCREENCAST_IFACE,
            "SelectSources",
            &src_handle,
            opts.response_timeout,
            Some(&session_handle),
            None,
            src_opts,
        )
        .await?;
        stage_timings_ms.insert("select_sources".into(), t.elapsed().as_millis());

        // 4. Start
        let t = Instant::now();
        let start_handle = fresh_token("lf_st");
        let mut start_opts = HashMap::new();
        start_opts.insert("handle_token", Value::from(start_handle.as_str()));
        let start_res = call_portal_request(
            &conn,
            PortalStage::Start,
            iface,
            "Start",
            &start_handle,
            opts.response_timeout,
            Some(&session_handle),
            Some(""),
            start_opts,
        )
        .await?;
        stage_timings_ms.insert("start".into(), t.elapsed().as_millis());

        let returned_token = start_res
            .get("restore_token")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| String::try_from(v).ok());
        let received_restore_token = returned_token.as_deref().is_some_and(|s| !s.is_empty());
        let token_action = if opts.allow_persist && persist_supported {
            let update = next_restore_token_after_start(sent_restore_token, returned_token.as_deref());
            let action = token_action_from_update(true, sent_restore_token, &update);
            if update != RestoreTokenUpdate::Unchanged {
                token_store.apply(opts.target, update);
                token_store.save_atomic(&opts.token_file)?;
            }
            action
        } else if !opts.allow_persist {
            TokenAction::Disabled
        } else {
            TokenAction::Unchanged
        };

        let granted_devices = start_res
            .get("devices")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| u32::try_from(v).ok());
        let streams = parse_streams(&start_res);

        // 5. OpenPipeWireRemote
        let t = Instant::now();
        let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let fd_reply = conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(SCREENCAST_IFACE),
                "OpenPipeWireRemote",
                &(&session_handle, empty_opts),
            )
            .await
            .map_err(|e| PortalSessionError::StageFailed {
                stage: PortalStage::OpenPipeWireRemote,
                kind: PortalFailureKind::TransportError,
                detail: e.to_string(),
            })?;
        let pipewire_fd: OwnedFd = fd_reply.body().deserialize()?;
        stage_timings_ms.insert("open_pipewire_remote".into(), t.elapsed().as_millis());

        let mode = match opts.target {
            PortalPersistTarget::ScreenCast => "screencast".to_owned(),
            PortalPersistTarget::RemoteDesktop => "remote-desktop".to_owned(),
        };

        Ok(PortalSessionReport {
            mode,
            portal_version,
            persist_supported,
            sent_restore_token,
            received_restore_token,
            token_action,
            granted_devices,
            streams,
            pipewire_fd_valid: true,
            stage_timings_ms,
            total_ms: started.elapsed().as_millis(),
        })
        .map(|report| (pipewire_fd, report))
    }
    .await;

    match run {
        Ok((pipewire_fd, report)) => Ok(ActivePortalSession {
            conn,
            session_handle,
            pipewire_fd,
            report,
            closed: false,
        }),
        Err(err) => {
            if let PortalSessionError::StageFailed { kind, .. } = &err {
                if opts.allow_persist
                    && should_clear_restore_token_on_error(sent_restore_token, *kind)
                {
                    token_store.apply(opts.target, RestoreTokenUpdate::Clear);
                    let _ = token_store.save_atomic(&opts.token_file);
                }
            }
            close_session_best_effort(&conn, &session_handle).await;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_portal_response_codes_and_token_actions() {
        assert_eq!(failure_from_code(1), PortalFailureKind::UserDeclined);
        assert_eq!(failure_from_code(2), PortalFailureKind::InteractionEnded);
        assert_eq!(failure_from_code(9), PortalFailureKind::PortalError);

        assert_eq!(
            token_action_from_update(true, false, &RestoreTokenUpdate::Save("a".into())),
            TokenAction::Saved
        );
        assert_eq!(
            token_action_from_update(true, true, &RestoreTokenUpdate::Save("b".into())),
            TokenAction::Rotated
        );
        assert_eq!(
            token_action_from_update(true, true, &RestoreTokenUpdate::Clear),
            TokenAction::Cleared
        );
        assert_eq!(
            token_action_from_update(false, false, &RestoreTokenUpdate::Save("a".into())),
            TokenAction::Disabled
        );
    }
}
