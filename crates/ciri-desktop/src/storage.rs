use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use ed25519_dalek::SigningKey;
use ciri_access::{
    generate_device_id, normalize_device_id, AccessStore, FixedPasswordHash,
};
use ciri_transport::{ed25519_fingerprint_hex, HbbsClient, RelayConfig};
#[cfg(target_os = "linux")]
use ciri_platform::wayland::{
    probe_portal_readonly, PortalPersistTarget, PortalTokenStore, RestoreTokenUpdate,
};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::transfer::{default_shared_dir, HostPolicyToggles};

/// Global application settings stored atomically (`0600`) in `settings.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub device_id: String,
    pub server_addr: String,
    pub relay_addr: String,
    pub server_key: String,
    #[serde(default = "default_direct_port")]
    pub direct_listen_port: u16,
    #[serde(default = "default_true")]
    pub lan_discovery_enabled: bool,
    #[serde(default = "default_true")]
    pub lan_discoverable: bool,
    /// When enabled, controller races a 0-hop LAN direct TCP path against the configured relay
    /// behind the scenes (still using only Device ID in UI).
    #[serde(default = "default_true")]
    pub auto_lan_direct: bool,
    #[serde(default = "default_true")]
    pub allow_temp_password: bool,
    #[serde(default = "default_true")]
    pub rotate_temp_on_disconnect: bool,
    #[serde(default)]
    pub fixed_password_enabled: bool,
    #[serde(default)]
    pub fixed_password_hash: Option<FixedPasswordHash>,
    #[serde(default = "default_true")]
    pub allow_clipboard_read: bool,
    #[serde(default = "default_true")]
    pub allow_clipboard_write: bool,
    #[serde(default = "default_true")]
    pub allow_file_upload: bool,
    #[serde(default = "default_true")]
    pub allow_file_download: bool,
    #[serde(default = "default_true")]
    pub allow_terminal: bool,
    #[serde(default)]
    pub allow_port_forward: bool,
    #[serde(default = "default_shared_dir_str")]
    pub shared_dir: String,
    #[serde(default)]
    pub dark_theme: bool,
    /// `"system"` | `"light"` | `"dark"` (empty falls back to `dark_theme` for backward compat).
    #[serde(default = "default_theme_mode_str")]
    pub theme_mode: String,
    #[serde(default = "default_quality_preset")]
    pub default_quality: u8,
    /// `"auto"` | `"motion"` | `"exact"`
    #[serde(default = "default_media_mode_str")]
    pub default_media_mode: String,
    /// `"fit"` | `"actual"`
    #[serde(default = "default_fit_mode_str")]
    pub default_fit_mode: String,
    #[serde(default = "default_max_fps")]
    pub max_fps: u8,
    #[serde(default)]
    pub auto_start_host: bool,
    #[serde(default = "default_true")]
    pub tray_resident: bool,
    #[serde(default)]
    pub auto_start_on_login: bool,
    #[serde(default)]
    pub privacy_mode_on_connect: bool,
    /// `"builtin"` | `"wallpaper"` | `"dpms"`
    #[serde(default = "default_privacy_style_str")]
    pub privacy_style: String,
    #[serde(default)]
    pub privacy_wallpaper_path: String,
    #[serde(default)]
    pub privacy_recent_wallpapers: Vec<String>,
    #[serde(default = "default_privacy_text_str")]
    pub privacy_custom_text: String,
    #[serde(default = "default_true")]
    pub privacy_all_monitors: bool,
    /// `"shortcut"` | `"fixed_password"` | `"custom_pin"`
    #[serde(default = "default_privacy_unlock_mode")]
    pub privacy_unlock_mode: String,
    #[serde(default)]
    pub privacy_pin_hash: Option<FixedPasswordHash>,
    #[serde(default)]
    pub lock_on_disconnect: bool,
    #[serde(default)]
    pub mute_audio_on_connect: bool,
    #[serde(default)]
    pub allow_remote_unlock: bool,
    #[serde(default)]
    pub view_only_default: bool,
    #[serde(default)]
    pub trace_logging: bool,
}

fn default_theme_mode_str() -> String {
    "system".into()
}

fn default_quality_preset() -> u8 {
    2
}

fn default_media_mode_str() -> String {
    "auto".into()
}

fn default_fit_mode_str() -> String {
    "fit".into()
}

fn default_max_fps() -> u8 {
    60
}

fn default_privacy_style_str() -> String {
    "builtin".into()
}

fn default_privacy_text_str() -> String {
    "飞燕远程维护中 · 隐私保护已开启".into()
}

fn default_privacy_unlock_mode() -> String {
    "shortcut".into()
}

fn default_direct_port() -> u16 {
    21199
}

fn default_true() -> bool {
    true
}

fn default_shared_dir_str() -> String {
    default_shared_dir().display().to_string()
}

impl AppSettings {
    pub fn load_or_init() -> Self {
        let path = default_settings_path();
        if let Ok(bytes) = fs::read(&path) {
            if let Ok(mut settings) = serde_json::from_slice::<Self>(&bytes) {
                if settings.device_id.trim().is_empty() {
                    settings.device_id = generate_device_id();
                }
                if settings.direct_listen_port == 0 {
                    settings.direct_listen_port = default_direct_port();
                }
                return settings;
            }
        }
        // Migrate server coordinates cleanly from legacy `profile.json` if present.
        let legacy = ConnectionProfile::load(&default_profile_path()).ok();
        let settings = Self {
            device_id: generate_device_id(),
            server_addr: legacy
                .as_ref()
                .map(|p| p.hbbs.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "172.16.103.126:21116".into()),
            relay_addr: legacy
                .as_ref()
                .map(|p| p.relay.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "172.16.103.126:21117".into()),
            server_key: legacy
                .as_ref()
                .map(|p| p.relay_key.clone())
                .unwrap_or_default(),
            direct_listen_port: default_direct_port(),
            lan_discovery_enabled: true,
            lan_discoverable: true,
            auto_lan_direct: true,
            allow_temp_password: true,
            rotate_temp_on_disconnect: true,
            fixed_password_enabled: false,
            fixed_password_hash: None,
            allow_clipboard_read: true,
            allow_clipboard_write: true,
            allow_file_upload: true,
            allow_file_download: true,
            allow_terminal: true,
            allow_port_forward: false,
            shared_dir: default_shared_dir_str(),
            dark_theme: false,
            theme_mode: "system".into(),
            default_quality: 2,
            default_media_mode: "auto".into(),
            default_fit_mode: "fit".into(),
            max_fps: 60,
            auto_start_host: false,
            tray_resident: true,
            auto_start_on_login: false,
            privacy_mode_on_connect: false,
            privacy_style: default_privacy_style_str(),
            privacy_wallpaper_path: String::new(),
            privacy_recent_wallpapers: Vec::new(),
            privacy_custom_text: default_privacy_text_str(),
            privacy_all_monitors: true,
            privacy_unlock_mode: default_privacy_unlock_mode(),
            privacy_pin_hash: None,
            lock_on_disconnect: false,
            mute_audio_on_connect: false,
            allow_remote_unlock: false,
            view_only_default: false,
            trace_logging: cfg!(debug_assertions),
        };
        let _ = settings.save_atomic();
        settings
    }

    /// Records a wallpaper path at the front of the MRU list (max 12) and prunes missing files.
    pub fn touch_recent_wallpaper(&mut self, path: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }
        self.privacy_recent_wallpapers.retain(|p| p != trimmed);
        self.privacy_recent_wallpapers.insert(0, trimmed.to_owned());
        self.privacy_recent_wallpapers.truncate(12);
    }

    pub fn save_atomic(&self) -> Result<()> {
        write_json_atomic_0600(&default_settings_path(), self)
    }

    /// Resets preference switches and display/privacy defaults to recommended values
    /// while preserving device ID, server coordinates, and any configured fixed password hash.
    pub fn reset_preferences_to_defaults(&mut self) {
        self.lan_discovery_enabled = true;
        self.lan_discoverable = true;
        self.auto_lan_direct = true;
        self.allow_temp_password = true;
        self.rotate_temp_on_disconnect = true;
        self.fixed_password_enabled = self.fixed_password_hash.is_some();
        self.allow_clipboard_read = true;
        self.allow_clipboard_write = true;
        self.allow_file_upload = true;
        self.allow_file_download = true;
        self.allow_terminal = true;
        self.allow_port_forward = false;
        self.dark_theme = false;
        self.theme_mode = default_theme_mode_str();
        self.default_quality = default_quality_preset();
        self.default_media_mode = default_media_mode_str();
        self.default_fit_mode = default_fit_mode_str();
        self.max_fps = default_max_fps();
        self.auto_start_host = false;
        self.tray_resident = true;
        self.auto_start_on_login = false;
        self.privacy_mode_on_connect = false;
        self.privacy_style = default_privacy_style_str();
        self.privacy_custom_text = default_privacy_text_str();
        self.privacy_all_monitors = true;
        self.privacy_unlock_mode = default_privacy_unlock_mode();
        self.lock_on_disconnect = false;
        self.mute_audio_on_connect = false;
        self.allow_remote_unlock = false;
        self.view_only_default = false;
        self.trace_logging = cfg!(debug_assertions);
    }

    pub fn to_policy_toggles(&self) -> HostPolicyToggles {
        HostPolicyToggles {
            allow_clipboard_read: self.allow_clipboard_read,
            allow_clipboard_write: self.allow_clipboard_write,
            allow_file_upload: self.allow_file_upload,
            allow_file_download: self.allow_file_download,
            allow_terminal: self.allow_terminal,
            allow_port_forward: self.allow_port_forward,
            shared_dir: PathBuf::from(&self.shared_dir),
            privacy_mode_on_connect: self.privacy_mode_on_connect,
            privacy_style: self.privacy_style.clone(),
            lock_on_disconnect: self.lock_on_disconnect,
            mute_audio_on_connect: self.mute_audio_on_connect,
            allow_remote_unlock: self.allow_remote_unlock,
            view_only_default: self.view_only_default,
        }
    }

    pub fn has_relay_server(&self) -> bool {
        !self.server_addr.trim().is_empty() && !self.relay_addr.trim().is_empty()
    }

    pub fn resolved_theme_key(&self) -> &'static str {
        match self.theme_mode.trim().to_ascii_lowercase().as_str() {
            "light" => "light",
            "dark" => "dark",
            "system" => "system",
            _ => {
                if self.dark_theme {
                    "dark"
                } else {
                    "system"
                }
            }
        }
    }
}

/// Saved remote terminal record (`0600` atomic JSON in `devices.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub name: String,
    #[serde(default)]
    pub hbbs: String,
    #[serde(default)]
    pub relay: String,
    #[serde(default)]
    pub relay_key: String,
    #[serde(default)]
    pub peer_id: String,
    /// Optional TOFU-pinned Ed25519 fingerprint (auto-populated on first successful handshake).
    #[serde(default)]
    pub peer_fp: String,
    #[serde(default)]
    pub direct: Option<String>,
    /// Optional remembered access password (empty if user prefers entering on connect).
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub last_connected_ms: u64,
    #[serde(default)]
    pub os_kind: String,
}

impl ConnectionProfile {
    /// Stable deduplication key (normalized device ID or direct address).
    pub fn device_key(&self) -> String {
        let id = normalize_device_id(&self.peer_id);
        if !id.is_empty() {
            return id;
        }
        self.direct
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.peer_fp.trim().to_owned())
    }

    pub fn is_direct(&self) -> bool {
        self.direct
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn validate(&self) -> Result<()> {
        let id = normalize_device_id(&self.peer_id);
        if id.is_empty() {
            bail!("请填写远端设备识别码（ID）");
        }
        if !self.peer_fp.trim().is_empty() {
            let _ = parse_fingerprint_hex(&self.peer_fp)?;
        }
        Ok(())
    }

    pub fn resolved_with(&self, settings: &AppSettings) -> Self {
        let mut out = self.clone();
        out.peer_id = normalize_device_id(&out.peer_id);
        if out.hbbs.trim().is_empty() {
            out.hbbs = settings.server_addr.trim().to_owned();
        }
        if out.relay.trim().is_empty() {
            out.relay = settings.relay_addr.trim().to_owned();
        }
        if out.relay_key.trim().is_empty() {
            out.relay_key = settings.server_key.trim().to_owned();
        }
        out
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| format!("read profile {}", path.display()))?;
        let profile: Self =
            serde_json::from_slice(&bytes).with_context(|| "parse profile json")?;
        profile.validate()?;
        Ok(profile)
    }
}

/// Persistent list of connected/configured remote terminals (`0600` atomic JSON).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceBook {
    pub devices: Vec<ConnectionProfile>,
}

impl DeviceBook {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes = fs::read(path).with_context(|| format!("read devices {}", path.display()))?;
        let book: Self = serde_json::from_slice(&bytes).with_context(|| "parse devices json")?;
        Ok(book)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        write_json_atomic_0600(path, self)
    }

    pub fn upsert(&mut self, profile: ConnectionProfile) {
        let key = profile.device_key();
        if let Some(existing) = self
            .devices
            .iter_mut()
            .find(|d| d.device_key().eq_ignore_ascii_case(&key))
        {
            let prev_fav = existing.favorite;
            let prev_name = existing.name.clone();
            let prev_pw = existing.password.clone();
            let prev_fp = existing.peer_fp.clone();
            *existing = profile;
            if existing.name.trim().is_empty() {
                existing.name = prev_name;
            }
            if existing.password.is_empty() {
                existing.password = prev_pw;
            }
            if existing.peer_fp.is_empty() {
                existing.peer_fp = prev_fp;
            }
            existing.favorite = existing.favorite || prev_fav;
        } else {
            self.devices.push(profile);
        }
    }

    pub fn remove_by_key(&mut self, key: &str) -> bool {
        let needle = normalize_device_id(key);
        let before = self.devices.len();
        self.devices.retain(|d| {
            let dk = d.device_key();
            !dk.eq_ignore_ascii_case(key)
                && !dk.eq_ignore_ascii_case(&needle)
                && !( !d.peer_fp.is_empty() && d.peer_fp.eq_ignore_ascii_case(key) )
        });
        self.devices.len() != before
    }
}

#[derive(Clone, Debug)]
pub struct GrantSummary {
    pub grant_id: String,
    pub controller_fp: String,
    pub is_active: bool,
}

#[derive(Clone, Debug)]
pub struct HostStatusSnapshot {
    pub host_fp: String,
    pub hostname: String,
    pub desktop: String,
    pub session_type: String,
    pub portal_persist_supported: bool,
    pub has_rdp_token: bool,
    pub global_paused: bool,
    pub grants: Vec<GrantSummary>,
    pub audit_log_count: usize,
    pub policy_version: u64,
    pub devices: Vec<ConnectionProfile>,
}

pub fn os_home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(p) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
            return PathBuf::from(p);
        }
        if let (Some(drive), Some(path)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
            let mut joined = PathBuf::from(drive);
            joined.push(path);
            if !joined.as_os_str().is_empty() {
                return joined;
            }
        }
    }
    std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn os_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

pub fn os_hostname() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(name) = fs::read_to_string("/etc/hostname") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    #[cfg(target_os = "windows")]
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    #[cfg(target_os = "windows")]
    {
        "Zireael Windows".into()
    }
    #[cfg(target_os = "macos")]
    {
        "Zireael macOS".into()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "Zireael Linux".into()
    }
}

pub fn state_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|s| !s.is_empty()))
        {
            return PathBuf::from(base).join("zireael");
        }
        return os_home_dir().join(".zireael");
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
            return PathBuf::from(xdg).join("zireael");
        }
        return os_home_dir()
            .join("Library")
            .join("Application Support")
            .join("Zireael");
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| os_home_dir().join(".local").join("state"));
        base.join("zireael")
    }
}

pub fn default_identity_path(role: &str) -> PathBuf {
    state_dir().join(format!("{role}-identity.key"))
}

pub fn default_policy_path() -> PathBuf {
    state_dir().join("access-policy.json")
}

pub fn default_profile_path() -> PathBuf {
    state_dir().join("profile.json")
}

pub fn default_settings_path() -> PathBuf {
    state_dir().join("settings.json")
}

pub fn default_devices_path() -> PathBuf {
    state_dir().join("devices.json")
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn parse_fingerprint_hex(s: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(s.trim()).context("invalid hex fingerprint")?;
    bytes
        .as_slice()
        .try_into()
        .context("fingerprint must be 32 bytes (64 hex chars)")
}

fn write_json_atomic_0600<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(value)?;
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

pub fn load_or_create_identity(path: &Path) -> Result<SigningKey> {
    match fs::read(path) {
        Ok(bytes) => {
            let raw: [u8; 32] = bytes
                .as_slice()
                .try_into()
                .context("identity key file must be 32 raw Ed25519 secret bytes")?;
            Ok(SigningKey::from_bytes(&raw))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            let key = SigningKey::generate(&mut OsRng);
            let tmp = path.with_extension("key.tmp");
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            opts.mode(0o600);
            let mut file = opts.open(&tmp)?;
            file.write_all(&key.to_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, path)?;
            Ok(key)
        }
        Err(err) => Err(err.into()),
    }
}

pub fn load_or_init_policy(path: &Path) -> Result<AccessStore> {
    if !path.exists() {
        return Ok(AccessStore::new());
    }
    AccessStore::load(path).with_context(|| format!("load access policy {}", path.display()))
}

pub fn save_device_profile(profile: ConnectionProfile) -> Result<ConnectionProfile> {
    profile.validate()?;
    let devices_path = default_devices_path();
    let mut book = DeviceBook::load(&devices_path).unwrap_or_default();
    book.upsert(profile.clone());
    book.save_atomic(&devices_path)?;
    Ok(profile)
}

pub fn import_profile_from_json(raw_json: &str) -> Result<ConnectionProfile> {
    let profile: ConnectionProfile =
        serde_json::from_str(raw_json.trim()).context("剪贴板内容不是有效的配置 JSON")?;
    save_device_profile(profile)
}

const SERVER_SHARE_PREFIX: &str = "zr1:";
const SERVER_SHARE_MAGIC: [u8; 4] = *b"ZRC1";
const SERVER_SHARE_VERSION: u8 = 1;

const CONNECT_SHARE_PREFIX: &str = "zrc1:";
const CONNECT_SHARE_MAGIC: [u8; 4] = *b"ZRN1";
const CONNECT_SHARE_VERSION: u8 = 1;

const PREFS_SHARE_PREFIX: &str = "zrp1:";
const PREFS_SHARE_MAGIC: [u8; 4] = *b"ZRP1";
const PREFS_SHARE_VERSION: u8 = 1;

/// Formats a remote device ID input string live as the user types or pastes:
/// when the non-whitespace characters are purely ASCII digits (or digits separated by spaces/hyphens),
/// groups them every 3 digits separated by a single space (e.g. `688575789` -> `688 575 789`).
/// Custom alphanumeric IDs are returned unchanged.
pub fn format_device_id_input(raw: &str) -> String {
    let digits_only: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if digits_only.is_empty() || !digits_only.bytes().all(|b| b.is_ascii_digit()) {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(digits_only.len() + digits_only.len() / 3);
    for (idx, ch) in digits_only.chars().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// Returns `true` when `addr` looks like a public/non-LAN server endpoint (public IP or public
/// domain name), so the UI can warn the user if no shared server access key is configured.
pub fn is_public_server_addr(addr: &str) -> bool {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return false;
    }
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .trim();
    if authority.is_empty() {
        return false;
    }
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if authority.matches(':').count() == 1 {
        authority.split(':').next().unwrap_or(authority)
    } else {
        authority
    };
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                let oct = v4.octets();
                let is_cgnat = oct[0] == 100 && (oct[1] & 0xc0) == 64;
                !(v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || is_cgnat)
            }
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
                let is_link_local = (seg0 & 0xffc0) == 0xfe80;
                !(v6.is_loopback() || v6.is_unspecified() || is_unique_local || is_link_local)
            }
        };
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || !lower.contains('.')
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".home")
        || lower.ends_with(".internal")
        || lower.ends_with(".localhost")
    {
        return false;
    }
    true
}

/// Built-in shareable server configuration payload encoded as a `zr1:<base64url>` token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfigShare {
    pub v: u8,
    pub s: String,
    pub r: String,
    pub k: String,
    #[serde(default = "default_true")]
    pub p: bool,
}

/// Encodes server coordinates (`server_addr`, `relay_addr`, `server_key`, `prefer_p2p`) into a
/// compact, integrity-checked, Base64URL-encoded share string (`zr1:...`).
pub fn encode_server_config_code(
    server_addr: &str,
    relay_addr: &str,
    server_key: &str,
    prefer_p2p: bool,
) -> Result<String> {
    let s = server_addr.trim();
    let r = relay_addr.trim();
    if s.is_empty() || r.is_empty() {
        bail!("请先填写完整的信令服务器与中继服务器地址");
    }
    let payload = ServerConfigShare {
        v: SERVER_SHARE_VERSION,
        s: s.to_owned(),
        r: r.to_owned(),
        k: server_key.trim().to_owned(),
        p: prefer_p2p,
    };
    let json = serde_json::to_vec(&payload).context("序列化服务器配置失败")?;
    let digest = Sha256::digest(&json);
    let checksum: [u8; 4] = [digest[0], digest[1], digest[2], digest[3]];

    let masked = mask_server_share_bytes(&json, &checksum);
    let mut raw = Vec::with_capacity(8 + masked.len());
    raw.extend_from_slice(&SERVER_SHARE_MAGIC);
    raw.extend_from_slice(&checksum);
    raw.extend_from_slice(&masked);
    Ok(format!("{SERVER_SHARE_PREFIX}{}", base64url_encode(&raw)))
}

/// Decodes and verifies a `zr1:<base64url>` server configuration token.
pub fn decode_server_config_code(input: &str) -> Result<ServerConfigShare> {
    let trimmed = input.trim();
    let body = trimmed
        .strip_prefix(SERVER_SHARE_PREFIX)
        .ok_or_else(|| anyhow::anyhow!("不是有效的飞燕配置码（缺少 zr1: 前缀）"))?;
    let raw = base64url_decode(body).context("配置码 Base64 解码失败，可能复制不完整")?;
    if raw.len() < 9 || raw[..4] != SERVER_SHARE_MAGIC {
        bail!("配置码格式无效或版本不受支持");
    }
    let checksum: [u8; 4] = [raw[4], raw[5], raw[6], raw[7]];
    let plain = mask_server_share_bytes(&raw[8..], &checksum);
    let digest = Sha256::digest(&plain);
    if digest[..4] != checksum {
        bail!("配置码校验失败（内容已被截断或篡改）");
    }
    let share: ServerConfigShare =
        serde_json::from_slice(&plain).context("解析配置码载荷失败")?;
    if share.v != SERVER_SHARE_VERSION {
        bail!("不支持的配置码版本 v{}", share.v);
    }
    if share.s.trim().is_empty() || share.r.trim().is_empty() {
        bail!("配置码缺少服务器或中继地址");
    }
    Ok(share)
}

/// Built-in shareable full remote-connect payload encoded as a `zrc1:<base64url>` token.
/// Carries device ID, optional password (temp or fixed), optional device name/OS, and optional
/// server coordinates so the receiving client can connect in one scan/paste.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectConfigShare {
    pub v: u8,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pw: String,
    /// `"none"` | `"temp"` | `"fixed"`
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pm: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub n: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub s: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub r: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub k: String,
    #[serde(default = "default_true")]
    pub p: bool,
}

/// Encodes a full remote-connect payload into an integrity-checked `zrc1:<base64url>` token.
pub fn encode_connect_config_code(payload: &ConnectConfigShare) -> Result<String> {
    let id = normalize_device_id(&payload.id);
    if id.is_empty() {
        bail!("缺少有效的设备识别码");
    }
    let mut normalized = payload.clone();
    normalized.v = CONNECT_SHARE_VERSION;
    normalized.id = id;
    let json = serde_json::to_vec(&normalized).context("序列化连接配置失败")?;
    let digest = Sha256::digest(&json);
    let checksum: [u8; 4] = [digest[0], digest[1], digest[2], digest[3]];

    let masked = mask_server_share_bytes(&json, &checksum);
    let mut raw = Vec::with_capacity(8 + masked.len());
    raw.extend_from_slice(&CONNECT_SHARE_MAGIC);
    raw.extend_from_slice(&checksum);
    raw.extend_from_slice(&masked);
    Ok(format!("{CONNECT_SHARE_PREFIX}{}", base64url_encode(&raw)))
}

/// Decodes and verifies a `zrc1:<base64url>` full remote-connect token.
pub fn decode_connect_config_code(input: &str) -> Result<ConnectConfigShare> {
    let trimmed = input.trim();
    let body = trimmed
        .strip_prefix(CONNECT_SHARE_PREFIX)
        .ok_or_else(|| anyhow::anyhow!("不是有效的飞燕连接码（缺少 zrc1: 前缀）"))?;
    let raw = base64url_decode(body).context("连接码 Base64 解码失败，可能复制不完整")?;
    if raw.len() < 9 || raw[..4] != CONNECT_SHARE_MAGIC {
        bail!("连接码格式无效或版本不受支持");
    }
    let checksum: [u8; 4] = [raw[4], raw[5], raw[6], raw[7]];
    let plain = mask_server_share_bytes(&raw[8..], &checksum);
    let digest = Sha256::digest(&plain);
    if digest[..4] != checksum {
        bail!("连接码校验失败（内容已被截断或篡改）");
    }
    let share: ConnectConfigShare =
        serde_json::from_slice(&plain).context("解析连接码载荷失败")?;
    if share.v != CONNECT_SHARE_VERSION {
        bail!("不支持的连接码版本 v{}", share.v);
    }
    if normalize_device_id(&share.id).is_empty() {
        bail!("连接码缺少有效的设备识别码");
    }
    Ok(share)
}

/// Built-in shareable Settings Center preferences payload encoded as a `zrp1:<base64url>` token.
/// Intentionally excludes per-machine identity (`device_id`), server coordinates (`zr1:`),
/// password hashes, and OS-specific local paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreferencesConfigShare {
    pub v: u8,
    pub tm: String,
    pub dq: u8,
    pub dm: String,
    pub df: String,
    pub fps: u8,
    pub ash: bool,
    pub tr: bool,
    pub ld: bool,
    pub ldv: bool,
    pub p2p: bool,
    pub atp: bool,
    pub rtd: bool,
    pub cr: bool,
    pub cw: bool,
    pub fu: bool,
    pub fd: bool,
    pub term: bool,
    pub pf: bool,
    pub pmc: bool,
    pub ps: String,
    pub pt: String,
    pub pam: bool,
    pub lod: bool,
    pub mac: bool,
    pub aru: bool,
    pub vod: bool,
}

impl PreferencesConfigShare {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            v: PREFS_SHARE_VERSION,
            tm: s.theme_mode.clone(),
            dq: s.default_quality,
            dm: s.default_media_mode.clone(),
            df: s.default_fit_mode.clone(),
            fps: s.max_fps,
            ash: s.auto_start_host,
            tr: s.tray_resident,
            ld: s.lan_discovery_enabled,
            ldv: s.lan_discoverable,
            p2p: s.auto_lan_direct,
            atp: s.allow_temp_password,
            rtd: s.rotate_temp_on_disconnect,
            cr: s.allow_clipboard_read,
            cw: s.allow_clipboard_write,
            fu: s.allow_file_upload,
            fd: s.allow_file_download,
            term: s.allow_terminal,
            pf: s.allow_port_forward,
            pmc: s.privacy_mode_on_connect,
            ps: s.privacy_style.clone(),
            pt: s.privacy_custom_text.clone(),
            pam: s.privacy_all_monitors,
            lod: s.lock_on_disconnect,
            mac: s.mute_audio_on_connect,
            aru: s.allow_remote_unlock,
            vod: s.view_only_default,
        }
    }

    pub fn apply_to(&self, s: &mut AppSettings) {
        if matches!(self.tm.as_str(), "system" | "light" | "dark") {
            s.theme_mode = self.tm.clone();
            s.dark_theme = self.tm == "dark";
        }
        s.default_quality = self.dq.min(3);
        if matches!(self.dm.as_str(), "auto" | "motion" | "exact") {
            s.default_media_mode = self.dm.clone();
        }
        if matches!(self.df.as_str(), "fit" | "actual") {
            s.default_fit_mode = self.df.clone();
        }
        s.max_fps = self.fps.clamp(15, 120);
        s.auto_start_host = self.ash;
        s.tray_resident = self.tr;
        s.lan_discovery_enabled = self.ld;
        s.lan_discoverable = self.ldv;
        s.auto_lan_direct = self.p2p;
        s.allow_temp_password = self.atp;
        s.rotate_temp_on_disconnect = self.rtd;
        s.allow_clipboard_read = self.cr;
        s.allow_clipboard_write = self.cw;
        s.allow_file_upload = self.fu;
        s.allow_file_download = self.fd;
        s.allow_terminal = self.term;
        s.allow_port_forward = self.pf;
        s.privacy_mode_on_connect = self.pmc;
        if matches!(self.ps.as_str(), "builtin" | "wallpaper" | "dpms") {
            s.privacy_style = self.ps.clone();
        }
        if !self.pt.trim().is_empty() {
            s.privacy_custom_text = self.pt.clone();
        }
        s.privacy_all_monitors = self.pam;
        s.lock_on_disconnect = self.lod;
        s.mute_audio_on_connect = self.mac;
        s.allow_remote_unlock = self.aru;
        s.view_only_default = self.vod;
    }
}

/// Encodes portable Settings Center preferences into an integrity-checked `zrp1:<base64url>` token.
pub fn encode_preferences_config_code(settings: &AppSettings) -> Result<String> {
    let payload = PreferencesConfigShare::from_settings(settings);
    let json = serde_json::to_vec(&payload).context("序列化配置中心偏好失败")?;
    let digest = Sha256::digest(&json);
    let checksum: [u8; 4] = [digest[0], digest[1], digest[2], digest[3]];

    let masked = mask_server_share_bytes(&json, &checksum);
    let mut raw = Vec::with_capacity(8 + masked.len());
    raw.extend_from_slice(&PREFS_SHARE_MAGIC);
    raw.extend_from_slice(&checksum);
    raw.extend_from_slice(&masked);
    Ok(format!("{PREFS_SHARE_PREFIX}{}", base64url_encode(&raw)))
}

/// Decodes and verifies a `zrp1:<base64url>` Settings Center preferences token.
pub fn decode_preferences_config_code(input: &str) -> Result<PreferencesConfigShare> {
    let trimmed = input.trim();
    let body = trimmed
        .strip_prefix(PREFS_SHARE_PREFIX)
        .ok_or_else(|| anyhow::anyhow!("不是有效的飞燕偏好配置码（缺少 zrp1: 前缀）"))?;
    let raw = base64url_decode(body).context("偏好配置码 Base64 解码失败，可能复制不完整")?;
    if raw.len() < 9 || raw[..4] != PREFS_SHARE_MAGIC {
        bail!("偏好配置码格式无效或版本不受支持");
    }
    let checksum: [u8; 4] = [raw[4], raw[5], raw[6], raw[7]];
    let plain = mask_server_share_bytes(&raw[8..], &checksum);
    let digest = Sha256::digest(&plain);
    if digest[..4] != checksum {
        bail!("偏好配置码校验失败（内容已被截断或篡改）");
    }
    let share: PreferencesConfigShare =
        serde_json::from_slice(&plain).context("解析偏好配置码载荷失败")?;
    if share.v != PREFS_SHARE_VERSION {
        bail!("不支持的偏好配置码版本 v{}", share.v);
    }
    Ok(share)
}

fn mask_server_share_bytes(data: &[u8], salt: &[u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    let mut pos = 0;
    while pos < data.len() {
        let mut h = Sha256::new();
        h.update(b"zireael-server-cfg-v1");
        h.update(salt);
        h.update(counter.to_le_bytes());
        let block = h.finalize();
        for &k in block.iter() {
            if pos >= data.len() {
                break;
            }
            out.push(data[pos] ^ k);
            pos += 1;
        }
        counter = counter.wrapping_add(1);
    }
    out
}

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(B64URL_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(B64URL_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 63) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(B64URL_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 63) as usize] as char);
    }
    out
}

fn base64url_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as u32),
        b'a'..=b'z' => Some((b - b'a' + 26) as u32),
        b'0'..=b'9' => Some((b - b'0' + 52) as u32),
        b'-' | b'+' => Some(62),
        b'_' | b'/' => Some(63),
        _ => None,
    }
}

fn base64url_decode(input: &str) -> Result<Vec<u8>> {
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    if bytes.len() % 4 == 1 {
        bail!("invalid base64 length");
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let (Some(a), Some(b), Some(c), Some(d)) = (
            base64url_val(bytes[i]),
            base64url_val(bytes[i + 1]),
            base64url_val(bytes[i + 2]),
            base64url_val(bytes[i + 3]),
        ) else {
            bail!("invalid base64 character");
        };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
        i += 4;
    }
    let rem = bytes.len() - i;
    if rem == 2 {
        let (Some(a), Some(b)) = (base64url_val(bytes[i]), base64url_val(bytes[i + 1])) else {
            bail!("invalid base64 character");
        };
        if (b & 0x0F) != 0 {
            bail!("non-canonical base64 trailing bits");
        }
        let n = (a << 18) | (b << 12);
        out.push(((n >> 16) & 0xFF) as u8);
    } else if rem == 3 {
        let (Some(a), Some(b), Some(c)) = (
            base64url_val(bytes[i]),
            base64url_val(bytes[i + 1]),
            base64url_val(bytes[i + 2]),
        ) else {
            bail!("invalid base64 character");
        };
        if (c & 0x03) != 0 {
            bail!("non-canonical base64 trailing bits");
        }
        let n = (a << 18) | (b << 12) | (c << 6);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
    }
    Ok(out)
}

pub fn toggle_device_favorite(device_key: &str) -> Result<bool> {
    let devices_path = default_devices_path();
    let mut book = DeviceBook::load(&devices_path).unwrap_or_default();
    let mut now_fav = false;
    if let Some(dev) = book
        .devices
        .iter_mut()
        .find(|d| d.device_key().eq_ignore_ascii_case(device_key))
    {
        dev.favorite = !dev.favorite;
        now_fav = dev.favorite;
        book.save_atomic(&devices_path)?;
    }
    Ok(now_fav)
}

pub fn revoke_single_grant(grant_id: &str) -> Result<()> {
    let path = default_policy_path();
    let mut store = load_or_init_policy(&path)?;
    store.revoke_grant(grant_id, now_epoch_ms())?;
    store.save_atomic(&path)?;
    Ok(())
}

pub fn remove_saved_device(device_key: &str) -> Result<bool> {
    let devices_path = default_devices_path();
    let mut book = DeviceBook::load(&devices_path).unwrap_or_default();
    let removed = book.remove_by_key(device_key);
    if removed {
        book.save_atomic(&devices_path)?;
    }
    // Also remove matching legacy `profile.json` so it can never resurrect on future migration.
    let legacy_path = default_profile_path();
    if let Ok(legacy) = ConnectionProfile::load(&legacy_path) {
        let lk = legacy.device_key();
        let needle = normalize_device_id(device_key);
        if lk.eq_ignore_ascii_case(device_key)
            || lk.eq_ignore_ascii_case(&needle)
            || (!legacy.peer_fp.is_empty() && legacy.peer_fp.eq_ignore_ascii_case(device_key))
        {
            let _ = fs::remove_file(&legacy_path);
        }
    }
    Ok(removed)
}

/// Queries live online status for every non-direct device in `devices` via the configured server.
pub async fn query_devices_online(
    settings: &AppSettings,
    devices: &[ConnectionProfile],
) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    if !settings.has_relay_server() {
        return out;
    }
    let peer_ids: Vec<String> = devices
        .iter()
        .filter(|d| !d.is_direct())
        .map(|d| normalize_device_id(&d.peer_id))
        .filter(|id| !id.is_empty())
        .collect();
    if peer_ids.is_empty() {
        return out;
    }
    let client = HbbsClient::new(RelayConfig {
        rendezvous_addr: settings.server_addr.clone(),
        relay_addr: settings.relay_addr.clone(),
        server_public_key: settings.server_key.clone(),
        timeout: Duration::from_secs(3),
    });
    if let Ok(flags) = client
        .query_online_status(&settings.device_id, &peer_ids)
        .await
    {
        for (id, online) in peer_ids.into_iter().zip(flags) {
            out.insert(id, online);
        }
    }
    out
}

pub async fn run_server_diagnostics(settings: &AppSettings) -> Result<String> {
    if !settings.has_relay_server() {
        bail!("请先填写信令与中继服务器地址");
    }
    let client = HbbsClient::new(RelayConfig {
        rendezvous_addr: settings.server_addr.clone(),
        relay_addr: settings.relay_addr.clone(),
        server_public_key: settings.server_key.clone(),
        timeout: Duration::from_secs(5),
    });
    let report = client.run_live_check().await?;
    Ok(format!(
        "服务器连通正常 · 注册 {}ms · 在线查询 {}ms ({}) · 中继往返 {}ms",
        report.register_peer_ms,
        report.online_check_ms,
        if report.reported_online { "在线" } else { "离线" },
        report.relay_roundtrip_ms,
    ))
}

pub async fn collect_host_status() -> Result<HostStatusSnapshot> {
    let host_key = load_or_create_identity(&default_identity_path("host"))?;
    let host_fp = ed25519_fingerprint_hex(&host_key.verifying_key());
    #[cfg(target_os = "linux")]
    let has_rdp_token = {
        let token_path = PortalTokenStore::default_path();
        let token_store = PortalTokenStore::load(&token_path).unwrap_or_default();
        token_store.get(PortalPersistTarget::RemoteDesktop).is_some()
    };
    #[cfg(not(target_os = "linux"))]
    let has_rdp_token = false;

    let policy_path = default_policy_path();
    let policy = load_or_init_policy(&policy_path).unwrap_or_else(|_| AccessStore::new());
    let grants: Vec<GrantSummary> = policy
        .grants
        .iter()
        .map(|g| GrantSummary {
            grant_id: g.grant_id.clone(),
            controller_fp: g.controller_key_fp.clone(),
            is_active: g.state == ciri_access::GrantState::Active,
        })
        .collect();
    let audit_log_count = policy.audit_log.len();
    let hostname = os_hostname();

    let devices_path = default_devices_path();
    let book = load_devices_with_one_time_migration(&devices_path, &default_profile_path());

    #[cfg(target_os = "linux")]
    let (desktop, session_type, portal_persist_supported) = match probe_portal_readonly().await {
        Ok(p) => (p.desktop, p.session_type, p.remote_desktop_supports_persist),
        Err(_) => (
            std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into()),
            std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into()),
            false,
        ),
    };
    #[cfg(target_os = "windows")]
    let (desktop, session_type, portal_persist_supported) =
        ("Windows Desktop".into(), "win32".into(), false);
    #[cfg(target_os = "macos")]
    let (desktop, session_type, portal_persist_supported) =
        ("macOS Aqua".into(), "cocoa".into(), false);
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let (desktop, session_type, portal_persist_supported) =
        ("Desktop".into(), std::env::consts::OS.into(), false);

    Ok(HostStatusSnapshot {
        host_fp,
        hostname,
        desktop,
        session_type,
        portal_persist_supported,
        has_rdp_token,
        global_paused: policy.global_paused,
        grants,
        audit_log_count,
        policy_version: policy.policy_version,
        devices: book.devices,
    })
}

pub fn set_global_pause(paused: bool) -> Result<()> {
    let path = default_policy_path();
    let mut store = load_or_init_policy(&path)?;
    let now = now_epoch_ms();
    if paused {
        store.pause_all(now);
    } else {
        store.resume_all(now);
    }
    store.save_atomic(&path)?;
    Ok(())
}

pub fn revoke_all_grants() -> Result<()> {
    let path = default_policy_path();
    let mut store = load_or_init_policy(&path)?;
    store.revoke_all(now_epoch_ms());
    store.save_atomic(&path)?;
    Ok(())
}

pub fn default_wallpapers_dir() -> PathBuf {
    state_dir().join("wallpapers")
}

/// Copies a user-selected image into Zireael's managed wallpapers directory (with SHA-256 dedup)
/// so deleting or moving the original external file never breaks the privacy curtain.
pub fn import_privacy_wallpaper(src: &Path) -> Result<PathBuf> {
    import_privacy_wallpaper_into(src, &default_wallpapers_dir())
}

fn import_privacy_wallpaper_into(src: &Path, dir: &Path) -> Result<PathBuf> {
    const MAX_WALLPAPER_BYTES: u64 = 32 * 1024 * 1024;
    let meta = fs::metadata(src).with_context(|| format!("无法读取图片文件: {}", src.display()))?;
    if !meta.is_file() {
        bail!("所选路径不是有效文件");
    }
    if meta.len() == 0 || meta.len() > MAX_WALLPAPER_BYTES {
        bail!("图片大小需在 1B ~ 32MB 之间");
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        bail!("仅支持 PNG / JPG / JPEG / WebP 格式图片");
    }

    let bytes = fs::read(src).with_context(|| format!("读取图片失败: {}", src.display()))?;
    let digest = hex::encode(Sha256::digest(&bytes));
    let short_hash = &digest[..12];

    let stem_raw = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper");
    let stem: String = stem_raw
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let stem = if stem.is_empty() { "wallpaper" } else { &stem };

    fs::create_dir_all(dir)?;
    let dest = dir.join(format!("wp-{short_hash}-{stem}.{ext}"));
    if !dest.exists() {
        let tmp = dir.join(format!(".wp-{short_hash}.tmp"));
        fs::write(&tmp, &bytes)?;
        fs::rename(&tmp, &dest)?;
    }
    Ok(dest)
}

/// Lists all managed privacy wallpapers sorted newest-first.
pub fn list_saved_wallpapers() -> Vec<PathBuf> {
    list_saved_wallpapers_in(&default_wallpapers_dir())
}

fn list_saved_wallpapers_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<(SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !path.is_file() {
                return None;
            }
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
                return None;
            }
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(UNIX_EPOCH);
            Some((mtime, path))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, p)| p).collect()
}

/// Removes a managed wallpaper copy after verifying it resides inside `default_wallpapers_dir()`.
pub fn delete_saved_wallpaper(path: &Path) -> Result<()> {
    delete_saved_wallpaper_in(path, &default_wallpapers_dir())
}

fn delete_saved_wallpaper_in(path: &Path, dir: &Path) -> Result<()> {
    let canon_dir = fs::canonicalize(dir)?;
    let canon_file = fs::canonicalize(path)?;
    if !canon_file.starts_with(&canon_dir) {
        bail!("拒绝删除非飞燕配置目录内的文件");
    }
    fs::remove_file(&canon_file)?;
    Ok(())
}

pub fn clear_portal_token() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let path = PortalTokenStore::default_path();
        let mut store = PortalTokenStore::load(&path)?;
        store.apply(PortalPersistTarget::RemoteDesktop, RestoreTokenUpdate::Clear);
        store.save_atomic(&path)?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        bail!("当前操作系统不使用 Wayland Portal 恢复令牌")
    }
}

fn load_devices_with_one_time_migration(devices_path: &Path, legacy_path: &Path) -> DeviceBook {
    if devices_path.exists() {
        return DeviceBook::load(devices_path).unwrap_or_default();
    }
    let mut book = DeviceBook::default();
    if let Ok(legacy) = ConnectionProfile::load(legacy_path) {
        if !legacy.device_key().is_empty() {
            book.upsert(legacy);
            let _ = book.save_atomic(devices_path);
        }
    }
    book
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_preferences_preserves_identity_and_server_coords() {
        let mut s = AppSettings {
            device_id: "713239303".into(),
            server_addr: "172.16.103.126:21116".into(),
            relay_addr: "172.16.103.126:21117".into(),
            server_key: "key==".into(),
            direct_listen_port: 21199,
            lan_discovery_enabled: false,
            lan_discoverable: false,
            auto_lan_direct: false,
            allow_temp_password: false,
            rotate_temp_on_disconnect: false,
            fixed_password_enabled: false,
            fixed_password_hash: Some(FixedPasswordHash::from_plaintext("secret99").unwrap()),
            allow_clipboard_read: false,
            allow_clipboard_write: false,
            allow_file_upload: false,
            allow_file_download: false,
            allow_terminal: false,
            allow_port_forward: true,
            shared_dir: "/tmp/shared".into(),
            dark_theme: true,
            theme_mode: "dark".into(),
            default_quality: 0,
            default_media_mode: "motion".into(),
            default_fit_mode: "actual".into(),
            max_fps: 30,
            auto_start_host: true,
            tray_resident: false,
            auto_start_on_login: true,
            privacy_mode_on_connect: true,
            privacy_style: "dpms".into(),
            privacy_wallpaper_path: "/tmp/a.png".into(),
            privacy_recent_wallpapers: Vec::new(),
            privacy_custom_text: "custom".into(),
            privacy_all_monitors: false,
            privacy_unlock_mode: "custom_pin".into(),
            privacy_pin_hash: None,
            lock_on_disconnect: true,
            mute_audio_on_connect: true,
            allow_remote_unlock: true,
            view_only_default: true,
            trace_logging: true,
        };
        s.reset_preferences_to_defaults();
        assert_eq!(s.device_id, "713239303");
        assert_eq!(s.server_addr, "172.16.103.126:21116");
        assert!(s.fixed_password_hash.is_some());
        assert!(s.fixed_password_enabled);
        assert_eq!(s.default_quality, 2);
        assert_eq!(s.theme_mode, "system");
        assert!(s.rotate_temp_on_disconnect);
        assert!(!s.auto_start_host);
        assert!(s.tray_resident);
        assert!(!s.allow_remote_unlock);
        assert_eq!(s.privacy_style, "builtin");
        assert_eq!(s.privacy_unlock_mode, "shortcut");
    }

    #[test]
    fn privacy_wallpaper_import_dedups_lists_and_deletes_safely() {
        let root = std::env::temp_dir().join(format!("lf-wp-test-{}", rand::random::<u64>()));
        let managed = root.join("wallpapers");
        fs::create_dir_all(&root).unwrap();

        let src = root.join("My Wallpaper!.png");
        fs::write(&src, b"\x89PNG\r\n\x1a\nfake-png-bytes").unwrap();

        let copied1 = import_privacy_wallpaper_into(&src, &managed).unwrap();
        let copied2 = import_privacy_wallpaper_into(&src, &managed).unwrap();
        assert_eq!(copied1, copied2);
        assert!(copied1.starts_with(&managed));

        // Removing the original external file must not affect the managed copy.
        fs::remove_file(&src).unwrap();
        assert!(copied1.is_file());

        let listed = list_saved_wallpapers_in(&managed);
        assert_eq!(listed, vec![copied1.clone()]);

        delete_saved_wallpaper_in(&copied1, &managed).unwrap();
        assert!(list_saved_wallpapers_in(&managed).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deleted_device_never_resurrects_from_legacy_profile() {
        let dir = std::env::temp_dir().join(format!("lf-del-test-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let devices_path = dir.join("devices.json");
        let legacy_path = dir.join("profile.json");

        let legacy = ConnectionProfile {
            name: "Legacy Host".into(),
            hbbs: "172.16.103.126:21116".into(),
            relay: "172.16.103.126:21117".into(),
            relay_key: "key==".into(),
            peer_id: "zr-fedora-host".into(),
            peer_fp: String::new(),
            direct: None,
            password: String::new(),
            favorite: false,
            last_connected_ms: 0,
            os_kind: String::new(),
        };
        write_json_atomic_0600(&legacy_path, &legacy).unwrap();

        // First load migrates legacy profile once.
        let mut book = load_devices_with_one_time_migration(&devices_path, &legacy_path);
        assert_eq!(book.devices.len(), 1);

        // User deletes it; subsequent loads must NOT re-import from legacy profile.
        assert!(book.remove_by_key("zr-fedora-host"));
        book.save_atomic(&devices_path).unwrap();

        let reloaded = load_devices_with_one_time_migration(&devices_path, &legacy_path);
        let _ = fs::remove_dir_all(&dir);
        assert!(reloaded.devices.is_empty());
    }

    #[test]
    fn device_book_upserts_persists_and_removes_atomically() {
        let path = std::env::temp_dir().join(format!("lf-devices-{}.json", rand::random::<u64>()));
        let mut book = DeviceBook::default();
        book.upsert(ConnectionProfile {
            name: "工作室主机".into(),
            hbbs: "172.16.103.126:21116".into(),
            relay: "172.16.103.126:21117".into(),
            relay_key: "key==".into(),
            peer_id: "482917305".into(),
            peer_fp: String::new(),
            direct: None,
            password: "secret".into(),
            favorite: true,
            last_connected_ms: 1234,
            os_kind: "linux".into(),
        });
        book.save_atomic(&path).unwrap();
        let mut reloaded = DeviceBook::load(&path).unwrap();
        assert_eq!(reloaded.devices.len(), 1);
        assert_eq!(reloaded.devices[0].peer_id, "482917305");
        assert!(reloaded.devices[0].validate().is_ok());

        assert!(reloaded.remove_by_key("482917305"));
        reloaded.save_atomic(&path).unwrap();
        let empty = DeviceBook::load(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert!(empty.devices.is_empty());
    }

    #[test]
    fn server_config_share_code_roundtrips_and_detects_tampering() {
        let code = encode_server_config_code(
            "10.10.0.89:21116",
            "10.10.0.89:21117",
            "RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=",
            true,
        )
        .expect("encode");
        assert!(code.starts_with("zr1:"));
        assert!(!code.contains("10.10.0.89"));
        assert!(!code.contains("RCAk3+nz"));

        let decoded = decode_server_config_code(&code).expect("decode");
        assert_eq!(decoded.s, "10.10.0.89:21116");
        assert_eq!(decoded.r, "10.10.0.89:21117");
        assert_eq!(decoded.k, "RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=");
        assert!(decoded.p);

        let mut tampered = code.clone().into_bytes();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
        let tampered_str = String::from_utf8(tampered).unwrap();
        assert!(decode_server_config_code(&tampered_str).is_err());
        assert!(decode_server_config_code(&code[..12]).is_err());
    }

    #[test]
    fn classifies_lan_and_public_server_addresses() {
        assert!(!is_public_server_addr(""));
        assert!(!is_public_server_addr("127.0.0.1:21116"));
        assert!(!is_public_server_addr("10.10.0.89:21116"));
        assert!(!is_public_server_addr("192.168.1.10:21117"));
        assert!(!is_public_server_addr("172.16.103.126:21116"));
        assert!(!is_public_server_addr("100.64.0.5:21116"));
        assert!(!is_public_server_addr("localhost:21116"));
        assert!(!is_public_server_addr("nas.local:21116"));
        assert!(!is_public_server_addr("[::1]:21116"));
        assert!(!is_public_server_addr("[fd00::1]:21116"));

        assert!(is_public_server_addr("203.0.113.10:21116"));
        assert!(is_public_server_addr("relay.example.com:21117"));
        assert!(is_public_server_addr("[2001:db8::1]:21116"));
    }

    #[test]
    fn formats_device_id_input_every_three_digits_and_preserves_alphanumeric() {
        assert_eq!(format_device_id_input(""), "");
        assert_eq!(format_device_id_input("68"), "68");
        assert_eq!(format_device_id_input("688"), "688");
        assert_eq!(format_device_id_input("6885"), "688 5");
        assert_eq!(format_device_id_input("688 "), "688");
        assert_eq!(format_device_id_input("688575789"), "688 575 789");
        assert_eq!(format_device_id_input("688-575-789"), "688 575 789");
        assert_eq!(format_device_id_input("688 575 789"), "688 575 789");
        assert_eq!(format_device_id_input("zr-fedora-host"), "zr-fedora-host");
    }
}
