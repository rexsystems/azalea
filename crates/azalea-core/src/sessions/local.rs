use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

#[cfg(desktop)]
use std::io::{Read, Write};

#[cfg(desktop)]
use base64::engine::general_purpose::STANDARD as B64;
#[cfg(desktop)]
use base64::Engine;
#[cfg(desktop)]
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
#[cfg(desktop)]
use serde_json::json;

#[cfg(desktop)]
struct LocalSession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

#[derive(Default)]
pub struct LocalTerminalManager {
    #[cfg(desktop)]
    sessions: HashMap<String, LocalSession>,
    #[cfg(mobile)]
    _sessions: HashMap<String, ()>,
}

pub type SharedLocalTerminalManager = Arc<Mutex<LocalTerminalManager>>;

pub fn init_local_terminal_manager() -> SharedLocalTerminalManager {
    Arc::new(Mutex::new(LocalTerminalManager::default()))
}

/// A shell the local terminal can start, for a settings list.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LocalShell {
    pub id: String,
    pub label: String,
}

#[cfg(desktop)]
struct ShellSpec {
    id: String,
    label: String,
    program: String,
    args: Vec<String>,
    env: Vec<(&'static str, &'static str)>,
}

#[cfg(desktop)]
impl ShellSpec {
    fn new(id: impl Into<String>, label: impl Into<String>, program: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
    #[cfg_attr(not(windows), allow(dead_code))]
    fn args(mut self, args: &[&str]) -> Self {
        self.args = args.iter().map(|a| a.to_string()).collect();
        self
    }
    fn command(&self) -> CommandBuilder {
        let mut cmd = CommandBuilder::new(&self.program);
        cmd.args(&self.args);
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        cmd
    }
}

/// The shells found on this computer; the first is the default.
#[cfg(all(desktop, windows))]
fn shell_specs() -> Vec<ShellSpec> {
    use std::path::{Path, PathBuf};
    let mut out = Vec::new();
    let pwsh = Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe");
    if pwsh.exists() {
        out.push(ShellSpec::new("pwsh", "PowerShell 7", pwsh.to_string_lossy()).args(&["-NoLogo"]));
    }
    out.push(
        ShellSpec::new("powershell", "Windows PowerShell", "powershell.exe").args(&["-NoLogo"]),
    );
    out.push(ShellSpec::new("cmd", "Command Prompt", "cmd.exe"));
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let wsl = PathBuf::from(&system_root).join(r"System32\wsl.exe");
    if wsl.exists() {
        // `~` starts in the Linux home folder rather than the Windows one.
        out.push(ShellSpec::new("wsl", "WSL", wsl.to_string_lossy()).args(&["~"]));
    }
    let git_roots = [
        std::env::var("ProgramW6432").ok(),
        std::env::var("ProgramFiles").ok(),
        std::env::var("LOCALAPPDATA")
            .ok()
            .map(|d| format!(r"{d}\Programs")),
    ];
    if let Some(bash) = git_roots
        .into_iter()
        .flatten()
        .map(|root| PathBuf::from(root).join(r"Git\bin\bash.exe"))
        .find(|p| p.exists())
    {
        let mut spec =
            ShellSpec::new("gitbash", "Git Bash", bash.to_string_lossy()).args(&["--login", "-i"]);
        // Keep the folder the terminal starts in instead of jumping to $HOME twice.
        spec.env.push(("CHERE_INVOKING", "1"));
        out.push(spec);
    }
    out
}

#[cfg(all(desktop, not(windows)))]
fn shell_specs() -> Vec<ShellSpec> {
    let login = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/bash".to_string());
    let name = |path: &str| {
        std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string())
    };
    let mut out = vec![ShellSpec::new(
        "login",
        format!("Login shell ({})", name(&login)),
        login.clone(),
    )];
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    // The login shell is already first.
    if let Ok(real) = std::fs::canonicalize(&login) {
        seen.insert(real);
    }
    for line in listed.lines() {
        let path = line.trim();
        if !path.starts_with('/') || path.ends_with("nologin") || path.ends_with("/false") {
            continue;
        }
        let Ok(real) = std::fs::canonicalize(path) else {
            continue;
        };
        // /bin/bash and /usr/bin/bash are often the same file.
        if !seen.insert(real) {
            continue;
        }
        out.push(ShellSpec::new(
            path,
            format!("{} ({path})", name(path)),
            path,
        ));
    }
    out
}

/// The shells the local terminal can start here, the default first.
pub fn available_local_shells() -> Vec<LocalShell> {
    #[cfg(desktop)]
    {
        shell_specs()
            .into_iter()
            .map(|s| LocalShell {
                id: s.id,
                label: s.label,
            })
            .collect()
    }
    #[cfg(mobile)]
    {
        Vec::new()
    }
}

/// The shell with this id, or the default when it is gone or not given.
#[cfg(desktop)]
fn pick_shell(id: Option<&str>) -> CommandBuilder {
    let specs = shell_specs();
    let spec = id
        .and_then(|id| specs.iter().find(|s| s.id == id))
        .or_else(|| specs.first());
    match spec {
        Some(spec) => spec.command(),
        None => CommandBuilder::new_default_prog(),
    }
}

pub fn start_local_terminal(
    app: crate::host::AppHandle,
    manager: SharedLocalTerminalManager,
    session_id: String,
    cols: u16,
    rows: u16,
    shell: Option<String>,
) -> anyhow::Result<()> {
    #[cfg(mobile)]
    {
        let _ = (app, manager, session_id, cols, rows, shell);
        anyhow::bail!("Local terminal is not available on mobile.");
    }
    #[cfg(desktop)]
    {
        if !session_id.starts_with("local-") {
            anyhow::bail!("Invalid local session id");
        }

        {
            let guard = manager.lock();
            if guard.sessions.contains_key(&session_id) {
                anyhow::bail!("Local terminal already exists");
            }
        }

        let pty = native_pty_system().openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let program = crate::agents::take_program(&session_id);
        #[cfg(windows)]
        let is_shell = program.is_none();
        let mut cmd = match program {
            Some(program) => {
                let mut cmd = CommandBuilder::new(&program.program);
                cmd.args(&program.args);
                for (key, value) in &program.env {
                    cmd.env(key, value);
                }
                for key in &program.env_remove {
                    cmd.env_remove(key);
                }
                cmd.cwd(&program.cwd);
                cmd
            }
            None => {
                let mut cmd = pick_shell(shell.as_deref());
                let home = std::env::var("USERPROFILE")
                    .or_else(|_| std::env::var("HOME"))
                    .unwrap_or_else(|_| ".".to_string());
                cmd.cwd(home);
                cmd
            }
        };
        cmd.env("TERM", "xterm-256color");
        // Azalea's own launch token and WebKit workaround would leak into browsers opened from the shell.
        #[cfg(target_os = "linux")]
        for key in [
            "XDG_ACTIVATION_TOKEN",
            "DESKTOP_STARTUP_ID",
            "WEBKIT_DISABLE_DMABUF_RENDERER",
        ] {
            cmd.env_remove(key);
        }

        let mut child = pty.slave.spawn_command(cmd)?;
        drop(pty.slave);

        let killer = child.clone_killer();
        let mut reader = pty.master.try_clone_reader()?;
        let writer = pty.master.take_writer()?;

        manager.lock().sessions.insert(
            session_id.clone(),
            LocalSession {
                master: pty.master,
                writer,
                killer,
            },
        );

        #[cfg(windows)]
        if is_shell {
            let mut guard = manager.lock();
            if let Some(session) = guard.sessions.get_mut(&session_id) {
                let _ = session.writer.write_all(b"\r\n");
                let _ = session.writer.flush();
            }
        }

        {
            let app = app.clone();
            let session_id = session_id.clone();
            let manager = manager.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            crate::recording::on_output(&session_id, &buf[..n]);
                            let _ = app.emit(
                                "terminal-output",
                                json!({
                                    "session_id": session_id,
                                    "data": B64.encode(&buf[..n]),
                                }),
                            );
                        }
                    }
                }
                let _ = child.wait();
                manager.lock().sessions.remove(&session_id);
                crate::recording::stop_and_notify(&app, &session_id);
                let _ = app.emit(
                    "terminal-status",
                    json!({ "session_id": session_id, "status": "exited" }),
                );
            });
        }

        let _ = app.emit(
            "terminal-status",
            json!({ "session_id": session_id, "status": "connected" }),
        );

        Ok(())
    }
}

impl LocalTerminalManager {
    pub fn write(&mut self, session_id: &str, data: &[u8]) -> anyhow::Result<()> {
        #[cfg(mobile)]
        {
            let _ = (session_id, data);
            anyhow::bail!("Local terminal is not available on mobile.");
        }
        #[cfg(desktop)]
        {
            let session = self
                .sessions
                .get_mut(session_id)
                .ok_or_else(|| anyhow::anyhow!("Unknown local terminal"))?;
            session.writer.write_all(data)?;
            session.writer.flush()?;
            Ok(())
        }
    }

    pub fn resize(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
        px_w: u16,
        px_h: u16,
    ) -> anyhow::Result<()> {
        #[cfg(mobile)]
        {
            let _ = (session_id, cols, rows, px_w, px_h);
            anyhow::bail!("Local terminal is not available on mobile.");
        }
        #[cfg(desktop)]
        {
            let session = self
                .sessions
                .get(session_id)
                .ok_or_else(|| anyhow::anyhow!("Unknown local terminal"))?;

            session.master.resize(PtySize {
                rows,
                cols,
                pixel_width: px_w,
                pixel_height: px_h,
            })?;
            crate::recording::on_resize(session_id, cols as u32, rows as u32);

            Ok(())
        }
    }

    pub fn close(&mut self, session_id: &str) {
        #[cfg(mobile)]
        {
            let _ = session_id;
        }
        #[cfg(desktop)]
        {
            if let Some(mut session) = self.sessions.remove(session_id) {
                let _ = session.killer.kill();
            }
        }
    }

    pub fn close_all(&mut self) {
        #[cfg(desktop)]
        {
            let ids: Vec<String> = self.sessions.keys().cloned().collect();
            for id in ids {
                self.close(&id);
            }
        }
    }
}
