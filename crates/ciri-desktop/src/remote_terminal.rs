use std::collections::HashMap;
use std::process::Stdio;

use ciri_media::SessionMessage;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;

const MAX_ACTIVE_TERMINALS: usize = 4;
const TERM_READ_CHUNK: usize = 16 * 1024;

struct RunningTerminal {
    stdin_tx: mpsc::UnboundedSender<Vec<u8>>,
    driver: tokio::task::JoinHandle<()>,
}

/// Pure-Rust cross-platform zero-SSH remote shell manager (`unsafe_code = "forbid"`).
/// Spawns native shells (`bash`/`sh` on Unix, `powershell.exe` on Windows with `CREATE_NO_WINDOW`)
/// and streams output over the active E2EE `SessionMessage` channel.
pub struct HostTerminalManager {
    out_tx: mpsc::UnboundedSender<SessionMessage>,
    sessions: HashMap<u32, RunningTerminal>,
}

impl HostTerminalManager {
    pub fn new(out_tx: mpsc::UnboundedSender<SessionMessage>) -> Self {
        Self {
            out_tx,
            sessions: HashMap::new(),
        }
    }

    pub fn open(&mut self, session_id: u32, allowed: bool) {
        if !allowed {
            let _ = self.out_tx.send(SessionMessage::TerminalClosed {
                session_id,
                exit_code: -1,
                reason: "被控端策略已禁用远程终端".into(),
            });
            return;
        }
        if self.sessions.contains_key(&session_id) {
            return;
        }
        if self.sessions.len() >= MAX_ACTIVE_TERMINALS {
            let _ = self.out_tx.send(SessionMessage::TerminalClosed {
                session_id,
                exit_code: -1,
                reason: format!("已达到同时开启终端上限 ({MAX_ACTIVE_TERMINALS})"),
            });
            return;
        }

        let mut cmd = build_shell_command();
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = self.out_tx.send(SessionMessage::TerminalClosed {
                    session_id,
                    exit_code: -1,
                    reason: format!("启动本机 Shell 失败: {err}"),
                });
                return;
            }
        };

        let Some(mut stdin) = child.stdin.take() else {
            let _ = self.out_tx.send(SessionMessage::TerminalClosed {
                session_id,
                exit_code: -1,
                reason: "无法绑定 Shell 标准输入".into(),
            });
            return;
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = self.out_tx.send(SessionMessage::TerminalClosed {
                session_id,
                exit_code: -1,
                reason: "无法绑定 Shell 标准输出".into(),
            });
            return;
        };
        let Some(mut stderr) = child.stderr.take() else {
            let _ = self.out_tx.send(SessionMessage::TerminalClosed {
                session_id,
                exit_code: -1,
                reason: "无法绑定 Shell 标准错误".into(),
            });
            return;
        };

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let out_tx = self.out_tx.clone();
        let driver = tokio::spawn(async move {
            let out_stdout = out_tx.clone();
            let stdout_task = tokio::spawn(async move {
                let mut buf = vec![0u8; TERM_READ_CHUNK];
                loop {
                    match stdout.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if out_stdout
                                .send(SessionMessage::TerminalOutput {
                                    session_id,
                                    data: buf[..n].to_vec(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });

            let out_stderr = out_tx.clone();
            let stderr_task = tokio::spawn(async move {
                let mut buf = vec![0u8; TERM_READ_CHUNK];
                loop {
                    match stderr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if out_stderr
                                .send(SessionMessage::TerminalOutput {
                                    session_id,
                                    data: buf[..n].to_vec(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });

            let stdin_task = tokio::spawn(async move {
                while let Some(bytes) = stdin_rx.recv().await {
                    if stdin.write_all(&bytes).await.is_err() {
                        break;
                    }
                    let _ = stdin.flush().await;
                }
            });

            let exit_code = match child.wait().await {
                Ok(status) => status.code().unwrap_or(0),
                Err(_) => -1,
            };
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            stdin_task.abort();

            let _ = out_tx.send(SessionMessage::TerminalClosed {
                session_id,
                exit_code,
                reason: format!("终端已退出 (code={exit_code})"),
            });
        });

        self.sessions
            .insert(session_id, RunningTerminal { stdin_tx, driver });
    }

    pub fn write_input(&self, session_id: u32, data: Vec<u8>) {
        if let Some(sess) = self.sessions.get(&session_id) {
            let _ = sess.stdin_tx.send(data);
        }
    }

    pub fn close(&mut self, session_id: u32) {
        if let Some(sess) = self.sessions.remove(&session_id) {
            sess.driver.abort();
        }
    }

    pub fn close_all(&mut self) {
        for (_, sess) in self.sessions.drain() {
            sess.driver.abort();
        }
    }
}

impl Drop for HostTerminalManager {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn build_shell_command() -> Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoLogo", "-NoProfile", "-Command", "-"]);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/bin/sh".into());
        let mut cmd = Command::new(shell);
        cmd.env("TERM", "dumb");
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn host_terminal_executes_command_and_respects_policy_denial() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut mgr = HostTerminalManager::new(tx);

        // Policy denied -> fail closed immediately.
        mgr.open(1, false);
        let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout")
            .expect("msg");
        assert!(matches!(
            msg,
            SessionMessage::TerminalClosed {
                session_id: 1,
                exit_code: -1,
                ..
            }
        ));

        // Allowed -> run real shell command and verify output.
        mgr.open(2, true);
        mgr.write_input(2, b"echo zireael_zero_ssh_ok\nexit 0\n".to_vec());
        let mut collected = String::new();
        let mut saw_closed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
                Ok(Some(SessionMessage::TerminalOutput {
                    session_id: 2,
                    data,
                })) => {
                    collected.push_str(&String::from_utf8_lossy(&data));
                }
                Ok(Some(SessionMessage::TerminalClosed {
                    session_id: 2,
                    exit_code,
                    ..
                })) => {
                    assert_eq!(exit_code, 0);
                    saw_closed = true;
                    break;
                }
                _ => break,
            }
        }
        assert!(
            collected.contains("zireael_zero_ssh_ok"),
            "unexpected terminal output: {collected:?}"
        );
        assert!(saw_closed);
    }
}
