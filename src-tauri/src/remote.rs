//! Remote scanning over SSH: copies the bundled `disk-agent` binary to the
//! remote host (Linux or Windows), runs it in `serve` mode through the ssh
//! pipe, and speaks its newline-delimited JSON protocol. The tree lives in
//! the remote agent's memory; only trimmed views cross the wire.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

/// How to authenticate to a host: an optional identity file and/or a
/// password (also used as an encrypted key's passphrase).
#[derive(Clone, Default)]
pub struct SshAuth {
    pub key_path: Option<String>,
    pub password: Option<String>,
}

impl SshAuth {
    /// Common options. All invocations multiplex over one connection: the
    /// first opens a master (kept 10 min), the rest are near-instant — so
    /// a password is asked for at most once per session.
    fn opts(&self) -> Vec<String> {
        let mut v: Vec<String> = vec![
            "-o".into(),
            // BatchMode must be off for the askpass helper to be consulted.
            format!(
                "BatchMode={}",
                if self.password.is_some() { "no" } else { "yes" }
            ),
            "-o".into(),
            "ControlMaster=auto".into(),
            "-o".into(),
            "ControlPath=/tmp/disk-usage-ssh-%r@%h-%p".into(),
            "-o".into(),
            "ControlPersist=600".into(),
        ];
        if let Some(key) = &self.key_path {
            v.push("-i".into());
            v.push(key.clone());
            v.push("-o".into());
            v.push("IdentitiesOnly=yes".into());
        }
        if self.password.is_some() {
            // Don't hang forever if the password is wrong.
            v.push("-o".into());
            v.push("NumberOfPasswordPrompts=1".into());
        }
        v
    }

    /// Feed the password to ssh without a TTY: SSH_ASKPASS points at a
    /// tiny helper that echoes an env var (the password never hits disk).
    fn apply_env(&self, cmd: &mut Command) {
        let Some(pw) = &self.password else { return };
        if let Ok(script) = askpass_script() {
            cmd.env("SSH_ASKPASS", script);
            cmd.env("SSH_ASKPASS_REQUIRE", "force");
            cmd.env("DISPLAY", ":0"); // required by older OpenSSH
            cmd.env("DUE_SSH_PASSWORD", pw);
        }
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.args(self.opts());
        self.apply_env(&mut cmd);
        cmd
    }
}

/// Write (once) the askpass helper and return its path.
fn askpass_script() -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join("disk-usage-explorer");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("askpass.sh");
    std::fs::write(&path, "#!/bin/sh\nprintf '%s\\n' \"$DUE_SSH_PASSWORD\"\n")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

pub struct Remote {
    pub host: String,
    child: Child,
    stdin: Mutex<ChildStdin>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>,
    next_id: AtomicU64,
}

impl Drop for Remote {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Remote {
    /// Send one request and wait for its reply.
    pub fn call(&self, mut req: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        req["id"] = json!(id);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        {
            let mut stdin = self.stdin.lock().unwrap();
            writeln!(stdin, "{req}").map_err(|e| format!("ssh pipe closed: {e}"))?;
            stdin.flush().map_err(|e| e.to_string())?;
        }
        let reply = rx
            .recv_timeout(timeout)
            .map_err(|_| "remote agent did not reply (connection lost?)".to_string());
        self.pending.lock().unwrap().remove(&id);
        let reply = reply?;
        if reply["ok"].as_bool() == Some(true) {
            Ok(reply["data"].clone())
        } else {
            Err(reply["error"].as_str().unwrap_or("remote error").to_string())
        }
    }
}

pub fn ssh_output(host: &str, cmd: &str, auth: &SshAuth) -> Result<String, String> {
    let out = auth
        .command("ssh")
        .arg(host)
        .arg(cmd)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Which bundled agent binary a remote needs, plus where to put it there.
/// Returns (local resource file name, remote destination, remote run path).
fn agent_target(host: &str, auth: &SshAuth) -> Result<(String, String, String), String> {
    match ssh_output(host, "uname -sm", auth) {
        Ok(uname) => {
            let parts: Vec<&str> = uname.split_whitespace().collect();
            let (os, arch) = (parts.first().copied().unwrap_or(""), parts.get(1).copied().unwrap_or(""));
            let file = match (os, arch) {
                ("Linux", "x86_64") => "disk-agent-x86_64-linux",
                ("Linux", "aarch64" | "arm64") => "disk-agent-aarch64-linux",
                ("Darwin", "arm64" | "aarch64") => "disk-agent-aarch64-macos",
                ("Darwin", "x86_64") => "disk-agent-x86_64-macos",
                _ => return Err(format!("Unsupported remote platform: {uname}")),
            };
            Ok((
                file.to_string(),
                ".disk-usage-agent".to_string(),
                "./.disk-usage-agent".to_string(),
            ))
        }
        // No uname: assume Windows OpenSSH (default shell cmd.exe).
        Err(_) => Ok((
            "disk-agent-x86_64-windows.exe".to_string(),
            "disk-usage-agent.exe".to_string(),
            "disk-usage-agent.exe".to_string(),
        )),
    }
}

/// Locate a bundled agent binary. The bundler preserves the configured
/// relative path ("resources/agent"); dev runs may not have a resolvable
/// resource dir at all, so fall back to exe-relative and source-tree
/// locations rather than depending on `resource_dir()`.
fn find_agent_binary(app: &AppHandle, file: &str) -> Option<std::path::PathBuf> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join("resources/agent").join(file));
        candidates.push(dir.join("agent").join(file));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // macOS bundle: Contents/MacOS/../Resources/...
            candidates.push(dir.join("../Resources/resources/agent").join(file));
            // dev: target/debug/resources/agent
            candidates.push(dir.join("resources/agent").join(file));
        }
    }
    // Building/running from the source tree.
    candidates.push(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources/agent")
            .join(file),
    );
    candidates.into_iter().find(|p| p.exists())
}

/// Copy the agent and start `serve`, wiring pushes to app events.
pub fn connect(app: &AppHandle, host: &str, auth: &SshAuth) -> Result<Remote, String> {
    let (file, dest, run) = agent_target(host, auth)?;
    let local = find_agent_binary(app, &file).ok_or_else(|| {
        format!(
            "Agent binary {file} is not bundled. Build it with scripts/build-agents.sh \
             (see README), then rebuild the app."
        )
    })?;

    // A lingering agent process keeps the binary locked on Linux ("text
    // file busy") and makes scp fail silently — clear it first.
    if !run.ends_with(".exe") {
        let _ = ssh_output(
            host,
            &format!("pkill -f {dest} >/dev/null 2>&1; rm -f {dest}; true"),
            auth,
        );
    }

    // Ship the binary (small; unconditional copy keeps versions in sync).
    let scp = auth
        .command("scp")
        .arg(&local)
        .arg(format!("{host}:{dest}"))
        .output()
        .map_err(|e| e.to_string())?;
    if !scp.status.success() {
        return Err(format!(
            "scp failed: {}",
            String::from_utf8_lossy(&scp.stderr).trim()
        ));
    }
    if !run.ends_with(".exe") {
        ssh_output(host, &format!("chmod +x {dest}"), auth)?;
    }

    let mut child = auth
        .command("ssh")
        .arg(host)
        .arg(format!("{run} serve"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let stdin = child.stdin.take().ok_or("no ssh stdin")?;
    let stdout = child.stdout.take().ok_or("no ssh stdout")?;
    let stderr = child.stderr.take().ok_or("no ssh stderr")?;

    // Drain stderr so ssh never blocks on it.
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("[remote-agent] {line}");
        }
    });

    let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>> = Arc::default();
    let (ready_tx, ready_rx) = mpsc::channel::<Value>();

    // Reader: route replies to callers, forward push events to the UI.
    {
        let pending = pending.clone();
        let app = app.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(id) = v["id"].as_u64() {
                    if let Some(tx) = pending.lock().unwrap().remove(&id) {
                        let _ = tx.send(v);
                    }
                } else {
                    match v["event"].as_str() {
                        Some("ready") => {
                            let _ = ready_tx.send(v);
                        }
                        Some("progress") => {
                            let _ = app.emit("scan:progress", v.clone());
                        }
                        Some("done") => {
                            let _ = app.emit("scan:done", v.clone());
                        }
                        Some("error") => {
                            let _ = app.emit(
                                "scan:error",
                                v["message"].as_str().unwrap_or("remote scan failed"),
                            );
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    ready_rx
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| "remote agent did not start (check ssh access and binary arch)".to_string())?;

    Ok(Remote {
        host: host.to_string(),
        child,
        stdin: Mutex::new(stdin),
        pending,
        next_id: AtomicU64::new(1),
    })
}
