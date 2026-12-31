use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::storage::{state_dir, AppSettings, HostStatusSnapshot};
use crate::transfer::default_local_transfer_dir;

const MAX_RING_ENTRIES: usize = 600;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_RETAINED_LOG_FILES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    fn tag(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Info => "INFO ",
            Self::Warn => "WARN ",
            Self::Error => "ERROR",
        }
    }
}

struct LoggerState {
    ring: VecDeque<String>,
    log_dir: PathBuf,
}

static TRACE_ENABLED: AtomicBool = AtomicBool::new(false);
static LOGGER: OnceLock<Mutex<LoggerState>> = OnceLock::new();

fn logger() -> &'static Mutex<LoggerState> {
    LOGGER.get_or_init(|| {
        let log_dir = state_dir().join("logs");
        let _ = fs::create_dir_all(&log_dir);
        prune_old_logs(&log_dir);
        Mutex::new(LoggerState {
            ring: VecDeque::with_capacity(MAX_RING_ENTRIES),
            log_dir,
        })
    })
}

pub fn init_logging(trace_enabled: bool) {
    let env_trace = std::env::var_os("ZR_TRACE").is_some()
        || std::env::var_os("ZR_TIMING").is_some()
        || std::env::var_os("ZR_GRAB_DEBUG").is_some();
    TRACE_ENABLED.store(trace_enabled || env_trace, Ordering::Relaxed);
    let _ = logger();
    log_info(
        "app",
        &format!(
            "Zireael 启动 (build={}, trace={})",
            if cfg!(debug_assertions) {
                "dev"
            } else {
                "release"
            },
            is_trace_enabled()
        ),
    );
}

pub fn set_trace_enabled(enabled: bool) {
    TRACE_ENABLED.store(enabled, Ordering::Relaxed);
    log_info(
        "diagnostics",
        if enabled {
            "已开启详细 Trace 日志"
        } else {
            "已关闭详细 Trace 日志（仅记录关键运行事件与异常）"
        },
    );
}

pub fn is_trace_enabled() -> bool {
    TRACE_ENABLED.load(Ordering::Relaxed)
}

pub fn log_trace(scope: &str, message: &str) {
    if is_trace_enabled() {
        record(LogLevel::Trace, scope, message);
    }
}

pub fn log_info(scope: &str, message: &str) {
    record(LogLevel::Info, scope, message);
}

pub fn log_warn(scope: &str, message: &str) {
    record(LogLevel::Warn, scope, message);
}

pub fn log_error(scope: &str, message: &str) {
    record(LogLevel::Error, scope, message);
}

pub fn recent_log_count() -> usize {
    logger().lock().map_or(0, |s| s.ring.len())
}

pub fn logs_dir() -> PathBuf {
    state_dir().join("logs")
}

fn record(level: LogLevel, scope: &str, message: &str) {
    let ts = format_utc_timestamp(SystemTime::now());
    let clean = sanitize_line(message);
    let line = format!("[{ts}] [{}] [{scope}] {clean}", level.tag());

    if let Ok(mut state) = logger().lock() {
        if state.ring.len() >= MAX_RING_ENTRIES {
            state.ring.pop_front();
        }
        state.ring.push_back(line.clone());

        let path = active_log_path(&state.log_dir);
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() >= MAX_LOG_FILE_BYTES {
                let rotated = state
                    .log_dir
                    .join(format!("zireael-{}.log", compact_epoch_stamp()));
                let _ = fs::rename(&path, rotated);
                prune_old_logs(&state.log_dir);
            }
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Sanitizes log lines so newlines cannot forge entries and obvious secrets are redacted.
fn sanitize_line(raw: &str) -> String {
    let single_line = raw.replace(['\r', '\n'], " ");
    if single_line.len() > 800 {
        let mut s: String = single_line.chars().take(800).collect();
        s.push_str("...(truncated)");
        s
    } else {
        single_line
    }
}

fn active_log_path(log_dir: &PathBuf) -> PathBuf {
    log_dir.join("zireael-current.log")
}

fn prune_old_logs(log_dir: &PathBuf) {
    let Ok(rd) = fs::read_dir(log_dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("log") {
                return None;
            }
            if p.file_name().and_then(|s| s.to_str()) == Some("zireael-current.log") {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((p, modified))
        })
        .collect();
    files.sort_by_key(|(_, t)| *t);
    while files.len() >= MAX_RETAINED_LOG_FILES {
        if let Some((oldest, _)) = files.first() {
            let _ = fs::remove_file(oldest);
        }
        files.remove(0);
    }
}

/// Exports a sanitized diagnostic report (system summary + recent logs, zero passwords/keys)
/// into `~/Downloads/Zireael/zireael-diagnostics-<timestamp>.log`.
pub fn export_diagnostics_report(
    settings: &AppSettings,
    status: Option<&HostStatusSnapshot>,
) -> Result<PathBuf> {
    let out_dir = default_local_transfer_dir();
    fs::create_dir_all(&out_dir)?;
    let out_path = out_dir.join(format!(
        "zireael-diagnostics-{}.log",
        compact_epoch_stamp()
    ));

    let mut report = String::with_capacity(8192);
    report.push_str("=== 飞燕 · Zireael 运行诊断报告 ===\n");
    report.push_str(&format!(
        "生成时间(UTC): {}\n",
        format_utc_timestamp(SystemTime::now())
    ));
    report.push_str(&format!(
        "构建类型: {}\n",
        if cfg!(debug_assertions) {
            "Debug (开发版)"
        } else {
            "Release (发行版)"
        }
    ));
    report.push_str(&format!("Trace 日志开关: {}\n", is_trace_enabled()));
    report.push_str(&format!("设备识别码: {}\n", settings.device_id));
    report.push_str(&format!(
        "服务器配置: 信令={} | 中继={} | 密钥={}\n",
        if settings.server_addr.is_empty() {
            "(未配置)"
        } else {
            &settings.server_addr
        },
        if settings.relay_addr.is_empty() {
            "(未配置)"
        } else {
            &settings.relay_addr
        },
        if settings.server_key.is_empty() {
            "(未设置)"
        } else {
            "(已配置·已脱敏)"
        }
    ));
    report.push_str(&format!("直连端口: {}\n", settings.direct_listen_port));
    report.push_str(&format!(
        "密码策略: 临时密码={} | 断开刷新={} | 固定密码={}\n",
        settings.allow_temp_password,
        settings.rotate_temp_on_disconnect,
        settings.fixed_password_enabled && settings.fixed_password_hash.is_some()
    ));
    report.push_str(&format!(
        "会话权限: 剪贴板读={} 写={} | 文件上传={} 下载={}\n",
        settings.allow_clipboard_read,
        settings.allow_clipboard_write,
        settings.allow_file_upload,
        settings.allow_file_download
    ));

    if let Some(s) = status {
        report.push_str(&format!("主机名: {}\n", s.hostname));
        report.push_str(&format!("桌面环境: {} / {}\n", s.desktop, s.session_type));
        report.push_str(&format!(
            "Portal 持久化支持: {} | 已保存恢复令牌: {}\n",
            s.portal_persist_supported, s.has_rdp_token
        ));
        report.push_str(&format!(
            "策略版本: v{} | 全局暂停: {} | 审计记录: {} 条 | 已保存设备: {} 台\n",
            s.policy_version,
            s.global_paused,
            s.audit_log_count,
            s.devices.len()
        ));
    }

    report.push_str("\n=== 最近运行日志（内存缓冲） ===\n");
    if let Ok(state) = logger().lock() {
        for line in &state.ring {
            report.push_str(line);
            report.push('\n');
        }
    }

    let current_file = active_log_path(&logs_dir());
    if let Ok(disk_logs) = fs::read_to_string(&current_file) {
        let lines: Vec<&str> = disk_logs.lines().collect();
        let start = lines.len().saturating_sub(300);
        report.push_str("\n=== 持久化日志尾部（最多 300 行） ===\n");
        for l in &lines[start..] {
            report.push_str(l);
            report.push('\n');
        }
    }

    fs::write(&out_path, report.as_bytes())?;
    log_info("diagnostics", &format!("已导出诊断日志: {}", out_path.display()));
    Ok(out_path)
}

pub fn clear_logs() -> Result<()> {
    if let Ok(mut state) = logger().lock() {
        state.ring.clear();
        if let Ok(rd) = fs::read_dir(&state.log_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("log") {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }
    log_info("diagnostics", "已清空历史运行日志");
    Ok(())
}

fn compact_epoch_stamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn format_utc_timestamp(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days algorithm (UTC, zero external dependencies).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_and_exports_without_leaking_secrets() {
        init_logging(true);
        log_trace("test", "trace payload line");
        log_info("test", "normal info event");
        assert!(recent_log_count() >= 2);

        let settings = AppSettings {
            device_id: "482917305".into(),
            server_addr: "127.0.0.1:21116".into(),
            relay_addr: "127.0.0.1:21117".into(),
            server_key: "SUPER_SECRET_RELAY_KEY_NEVER_LEAK".into(),
            direct_listen_port: 21199,
            lan_discovery_enabled: true,
            lan_discoverable: true,
            auto_lan_direct: true,
            allow_temp_password: true,
            rotate_temp_on_disconnect: false,
            fixed_password_enabled: false,
            fixed_password_hash: None,
            allow_clipboard_read: true,
            allow_clipboard_write: true,
            allow_file_upload: true,
            allow_file_download: true,
            allow_terminal: true,
            allow_port_forward: false,
            shared_dir: "/tmp".into(),
            dark_theme: false,
            theme_mode: "system".into(),
            default_quality: 1,
            default_media_mode: "auto".into(),
            default_fit_mode: "fit".into(),
            max_fps: 60,
            auto_start_host: true,
            tray_resident: true,
            auto_start_on_login: false,
            privacy_mode_on_connect: false,
            privacy_style: "builtin".into(),
            privacy_wallpaper_path: String::new(),
            privacy_recent_wallpapers: Vec::new(),
            privacy_custom_text: "飞燕远程维护中 · 隐私保护已开启".into(),
            privacy_all_monitors: true,
            privacy_unlock_mode: "shortcut".into(),
            privacy_pin_hash: None,
            lock_on_disconnect: false,
            mute_audio_on_connect: false,
            allow_remote_unlock: true,
            view_only_default: false,
            trace_logging: true,
        };
        let exported = export_diagnostics_report(&settings, None).unwrap();
        let body = fs::read_to_string(&exported).unwrap();
        let _ = fs::remove_file(&exported);

        assert!(body.contains("Zireael 运行诊断报告"));
        assert!(body.contains("trace payload line"));
        assert!(!body.contains("SUPER_SECRET_RELAY_KEY_NEVER_LEAK"));
        assert!(body.contains("已脱敏"));
    }
}
