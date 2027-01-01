#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Suppresses the transient console window when spawning background helper commands from a
/// Windows GUI subsystem process (`windows_subsystem = "windows"`).
#[cfg(target_os = "windows")]
pub(crate) fn hide_windows_console(cmd: &mut Command) -> &mut Command {
    cmd.creation_flags(CREATE_NO_WINDOW)
}

use crate::diagnostics::{log_info, log_warn};
use crate::engine::HostServiceEvent;

/// Holds an OS idle/sleep inhibitor while a remote host session is active so the OS
/// never triggers auto screen-off or auto screen-lock mid-session.
struct IdleInhibitGuard {
    child: Option<Child>,
}

impl IdleInhibitGuard {
    fn acquire() -> Self {
        #[cfg(target_os = "linux")]
        let child = Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=Zireael",
                "--why=Remote desktop session active",
                "--mode=block",
                "sleep",
                "infinity",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();

        #[cfg(target_os = "macos")]
        let child = Command::new("caffeinate")
            .args(["-di"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();

        #[cfg(target_os = "windows")]
        let child = {
            let mut cmd = Command::new("powershell");
            hide_windows_console(&mut cmd)
                .args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; \
                     public class SrPwr { [DllImport(\"kernel32.dll\")] public static extern uint \
                     SetThreadExecutionState(uint esFlags); }'; \
                     [void][SrPwr]::SetThreadExecutionState(0x80000003); \
                     while ($true) { Start-Sleep -Seconds 30 }",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        };

        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let child: Option<Child> = None;

        if child.is_some() {
            log_info("power", "受控期间已启用防空闲息屏/休眠抑制");
        }
        Self { child }
    }
}

impl Drop for IdleInhibitGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            log_info("power", "受控结束，已释放防空闲息屏/休眠抑制");
        }
    }
}

/// RAII guard for host-side session effects (idle inhibit, privacy mode, audio mute, lock-on-disconnect).
/// Guarantees physical displays, curtains, audio, and power policy are restored cleanly on disconnect.
pub struct HostSessionGuard {
    privacy_style: String,
    privacy_active: bool,
    audio_muted: bool,
    lock_on_disconnect: bool,
    event_tx: Option<async_channel::Sender<HostServiceEvent>>,
    _idle_inhibit: IdleInhibitGuard,
}

impl HostSessionGuard {
    pub fn enter(
        privacy_on_connect: bool,
        privacy_style: String,
        mute_audio_on_connect: bool,
        lock_on_disconnect: bool,
        event_tx: Option<async_channel::Sender<HostServiceEvent>>,
    ) -> Self {
        let idle_inhibit = IdleInhibitGuard::acquire();
        let mut guard = Self {
            privacy_style,
            privacy_active: false,
            audio_muted: false,
            lock_on_disconnect,
            event_tx,
            _idle_inhibit: idle_inhibit,
        };
        if privacy_on_connect {
            match guard.set_privacy(true) {
                Ok(msg) => log_info("privacy", &msg),
                Err(err) => log_warn("privacy", &err),
            }
        }
        if mute_audio_on_connect {
            match set_host_audio_muted(true) {
                Ok(()) => {
                    log_info("audio", "被控接入时已自动静音本机扬声器");
                    guard.audio_muted = true;
                }
                Err(err) => log_warn("audio", &err),
            }
        }
        guard
    }

    pub fn is_privacy_active(&self) -> bool {
        self.privacy_active
    }

    pub fn set_privacy(&mut self, enabled: bool) -> Result<String, String> {
        // On Linux Wayland, PipeWire captures the entire compositor output so a fullscreen
        // curtain window would blind the remote controller; always use hardware DPMS blanking
        // for live remote privacy mode on Linux.
        let use_dpms = self.privacy_style == "dpms" || cfg!(target_os = "linux");
        if use_dpms {
            let res = set_privacy_mode(enabled);
            if res.is_ok() {
                self.privacy_active = enabled;
            }
            return res;
        }
        if let Some(tx) = &self.event_tx {
            let _ = tx.try_send(HostServiceEvent::PrivacyCurtain(enabled));
            self.privacy_active = enabled;
            return Ok(if enabled {
                "隐私模式已开启（被控端已展开防采集幕布，远端可正常操控）".into()
            } else {
                "隐私模式已关闭（已恢复被控端桌面显示）".into()
            });
        }
        Err("当前无 GUI 宿主实例，无法展开隐私幕布".into())
    }
}

impl Drop for HostSessionGuard {
    fn drop(&mut self) {
        if self.privacy_active {
            if self.privacy_style == "dpms" || cfg!(target_os = "linux") {
                if let Err(err) = set_privacy_mode(false) {
                    log_warn("privacy", &format!("断开时恢复物理显示失败: {err}"));
                } else {
                    log_info("privacy", "远端断开，已自动退出隐私模式并恢复物理显示");
                }
            } else if let Some(tx) = &self.event_tx {
                let _ = tx.try_send(HostServiceEvent::PrivacyCurtain(false));
            }
        }
        if self.audio_muted {
            let _ = set_host_audio_muted(false);
        }
        if self.lock_on_disconnect {
            match lock_host_screen() {
                Ok(msg) => log_info("security", &format!("断开后自动锁屏: {msg}")),
                Err(err) => log_warn("security", &format!("断开后自动锁屏失败: {err}")),
            }
        }
    }
}

/// Blanks/restores local physical monitor(s) while remote capture stays active.
pub fn set_privacy_mode(enabled: bool) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let arg = if enabled { "off" } else { "on" };
        if let Ok(out) = Command::new("kscreen-doctor").args(["--dpms", arg]).output() {
            if out.status.success() {
                return Ok(if enabled {
                    "隐私模式已开启（物理显示器已息屏，远端画面正常）".into()
                } else {
                    "隐私模式已关闭（物理显示器已点亮）".into()
                });
            }
        }
        if let Ok(out) = Command::new("xset").args(["dpms", "force", arg]).output() {
            if out.status.success() {
                return Ok(if enabled {
                    "隐私模式已开启（X11 物理显示器已息屏）".into()
                } else {
                    "隐私模式已关闭（X11 物理显示器已点亮）".into()
                });
            }
        }
        Err("当前桌面环境不支持 DPMS 物理息屏（建议改用内置隐私幕布或自定义壁纸）".into())
    }
    #[cfg(target_os = "windows")]
    {
        let state = if enabled { "2" } else { "-1" };
        let script = format!(
            "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; \
             public class SrMon {{ [DllImport(\"user32.dll\")] public static extern int \
             SendMessage(int hWnd, int hMsg, int wParam, int lParam); }}'; \
             [SrMon]::SendMessage(-1, 0x0112, 0xF170, {state})"
        );
        let mut cmd = Command::new("powershell");
        match hide_windows_console(&mut cmd)
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .output()
        {
            Ok(out) if out.status.success() => Ok(if enabled {
                "隐私模式已开启（显示器已关闭）".into()
            } else {
                "隐私模式已关闭（显示器已唤醒）".into()
            }),
            Ok(out) => Err(format!(
                "切换显示状态失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => Err(format!("无法调用 PowerShell 控制显示器: {err}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let res = if enabled {
            Command::new("pmset").arg("displaysleepnow").output()
        } else {
            Command::new("caffeinate").args(["-u", "-t", "2"]).output()
        };
        match res {
            Ok(out) if out.status.success() => Ok(if enabled {
                "隐私模式已开启（macOS 显示器已休眠）".into()
            } else {
                "隐私模式已关闭（macOS 显示器已唤醒）".into()
            }),
            Ok(out) => Err(format!(
                "切换显示状态失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => Err(format!("无法调用 macOS 电源命令: {err}")),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = enabled;
        Err("当前操作系统暂不支持隐私模式息屏".into())
    }
}

/// Locks the host OS desktop session immediately.
pub fn lock_host_screen() -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let session_id = resolve_linux_session_id();
        let mut cmd = Command::new("loginctl");
        cmd.arg("lock-session");
        if let Some(id) = session_id {
            cmd.arg(id);
        }
        match cmd.output() {
            Ok(out) if out.status.success() => Ok("已锁定远端屏幕".into()),
            Ok(out) => Err(format!(
                "锁屏失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => Err(format!("无法调用 loginctl: {err}")),
        }
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("rundll32.exe");
        match hide_windows_console(&mut cmd)
            .args(["user32.dll,LockWorkStation"])
            .output()
        {
            Ok(out) if out.status.success() => Ok("已锁定 Windows 工作站".into()),
            Ok(out) => Err(format!(
                "锁屏失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => Err(format!("无法调用 LockWorkStation: {err}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        match Command::new("pmset").arg("displaysleepnow").output() {
            Ok(out) if out.status.success() => Ok("已触发 macOS 锁屏/熄屏".into()),
            Ok(out) => Err(format!(
                "锁屏失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => Err(format!("无法调用 pmset: {err}")),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err("当前操作系统暂不支持远程锁屏".into())
    }
}

/// Attempts to wake and unlock the host OS desktop session.
pub fn unlock_host_screen() -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        // Best-effort wake display first.
        let _ = Command::new("kscreen-doctor").args(["--dpms", "on"]).output();
        let _ = Command::new("xset").args(["dpms", "force", "on"]).output();
        let session_id = resolve_linux_session_id();
        let mut cmd = Command::new("loginctl");
        cmd.arg("unlock-session");
        if let Some(id) = session_id {
            cmd.arg(id);
        }
        match cmd.output() {
            Ok(out) if out.status.success() => Ok("已发送远端解锁指令".into()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                Err(format!(
                    "系统拒绝直接无密解锁（需 polkit 授权或直接在锁屏画面输入系统密码）: {stderr}"
                ))
            }
            Err(err) => Err(format!("无法调用 loginctl: {err}")),
        }
    }
    #[cfg(target_os = "windows")]
    {
        Err("Windows 锁屏解锁需以系统服务模式运行被控端，当前用户态进程无法绕过 SAS 安全桌面".into())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("caffeinate").args(["-u", "-t", "2"]).output();
        Err("已唤醒 macOS 屏幕；系统安全策略要求在锁屏界面直接输入登录密码解锁".into())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err("当前操作系统暂不支持远程解锁".into())
    }
}

/// Mutes or unmutes the default host audio output sink.
pub fn set_host_audio_muted(muted: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let flag = if muted { "1" } else { "0" };
        if let Ok(out) = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", flag])
            .output()
        {
            if out.status.success() {
                return Ok(());
            }
        }
        match Command::new("pactl")
            .args(["set-sink-mute", "@DEFAULT_SINK@", flag])
            .output()
        {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            Err(err) => Err(format!("wpctl / pactl 不可用: {err}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script = if muted {
            "set volume output muted true"
        } else {
            "set volume output muted false"
        };
        match Command::new("osascript").args(["-e", script]).output() {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            Err(err) => Err(format!("osascript 不可用: {err}")),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = muted;
        Ok(())
    }
}

/// Creates or removes the user-level login autostart entry.
pub fn sync_autostart_entry(enabled: bool) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let path = linux_autostart_path();
        if !enabled {
            if path.exists() {
                std::fs::remove_file(&path)
                    .map_err(|e| format!("移除开机自启配置失败: {e}"))?;
            }
            return Ok("已关闭开机自启".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建 autostart 目录失败: {e}"))?;
        }
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "zireael".into());
        let desktop = format_linux_autostart_desktop(&exe);
        std::fs::write(&path, desktop).map_err(|e| format!("写入开机自启配置失败: {e}"))?;
        Ok(format!("已开启开机自启 ({})", path.display()))
    }
    #[cfg(target_os = "windows")]
    {
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        if !enabled {
            let mut cmd = Command::new("reg");
            let _ = hide_windows_console(&mut cmd)
                .args(["delete", RUN_KEY, "/v", "Zireael", "/f"])
                .output();
            return Ok("已关闭 Windows 开机自启".into());
        }
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "zireael.exe".into());
        let cmd_val = format!("\"{exe}\" --minimized");
        let mut cmd = Command::new("reg");
        match hide_windows_console(&mut cmd)
            .args(["add", RUN_KEY, "/v", "Zireael", "/t", "REG_SZ", "/d", &cmd_val, "/f"])
            .output()
        {
            Ok(out) if out.status.success() => Ok("已开启 Windows 开机自启（注册表 Run）".into()),
            Ok(out) => Err(format!(
                "写入 Windows 开机自启失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => Err(format!("无法调用 reg.exe: {err}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let path = macos_launch_agent_path();
        if !enabled {
            if path.exists() {
                std::fs::remove_file(&path)
                    .map_err(|e| format!("移除 macOS LaunchAgent 失败: {e}"))?;
            }
            return Ok("已关闭 macOS 开机自启".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建 LaunchAgents 目录失败: {e}"))?;
        }
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "zireael".into());
        let plist = format_macos_launch_agent_plist(&exe);
        std::fs::write(&path, plist).map_err(|e| format!("写入 macOS LaunchAgent 失败: {e}"))?;
        Ok(format!("已开启 macOS 开机自启 ({})", path.display()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = enabled;
        Ok("已保存开机自启偏好".into())
    }
}

#[cfg(any(target_os = "linux", test))]
fn format_linux_autostart_desktop(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Zireael Remote Desktop\n\
         Name[zh_CN]=飞燕远程桌面\n\
         Comment=Zireael 远程桌面\n\
         Exec={exe} --minimized\n\
         Icon=io.zireael.zireael\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_launch_agent_plist(exe: &str) -> String {
    let escaped = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>Label</key>\n\
           <string>io.zireael.zireael</string>\n\
           <key>ProgramArguments</key>\n\
           <array>\n\
             <string>{escaped}</string>\n\
             <string>--minimized</string>\n\
           </array>\n\
           <key>RunAtLoad</key>\n\
           <true/>\n\
         </dict>\n\
         </plist>\n"
    )
}

#[cfg(target_os = "macos")]
fn macos_launch_agent_path() -> PathBuf {
    crate::storage::os_home_dir()
        .join("Library")
        .join("LaunchAgents")
        .join("io.zireael.zireael.plist")
}

#[cfg(target_os = "linux")]
fn linux_autostart_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("autostart").join("io.zireael.zireael.desktop")
}

#[cfg(target_os = "linux")]
fn resolve_linux_session_id() -> Option<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID") {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let out = Command::new("loginctl")
        .args(["list-sessions", "--no-legend"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let user = std::env::var("USER").unwrap_or_default();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 && (user.is_empty() || cols[2] == user) && cols[3].starts_with("seat") {
            return Some(cols[0].to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{format_linux_autostart_desktop, format_macos_launch_agent_plist};

    #[test]
    fn autostart_templates_include_minimized_flag_and_escape_xml() {
        let desktop = format_linux_autostart_desktop("/usr/local/bin/zireael");
        assert!(desktop.contains("Exec=/usr/local/bin/zireael --minimized"));
        assert!(desktop.contains("X-GNOME-Autostart-enabled=true"));

        let plist = format_macos_launch_agent_plist("/Applications/Zireael&Co.app/MacOS/zireael");
        assert!(plist.contains("Zireael&amp;Co.app"));
        assert!(plist.contains("<string>--minimized</string>"));
        assert!(plist.contains("<true/>"));
    }
}
