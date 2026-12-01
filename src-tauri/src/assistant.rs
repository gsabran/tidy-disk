//! Chat with a locally installed coding agent (Claude Code or Codex) that
//! can scan and stage items for deletion through our MCP server.
//!
//! Claude Code runs as one long-lived `claude -p` process speaking
//! stream-json over stdin/stdout. Codex runs one `codex exec --json`
//! process per turn, resuming the same thread. Both are restricted to
//! read-only access plus our tools: only the user can empty the Trash.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::AppState;

/// MCP server key in the agents' config (tool names become
/// `mcp__tidy_disk__scan`, ...).
const MCP_KEY: &str = "tidy_disk";
const TOOLS: [&str; 4] = ["scan", "stage_for_deletion", "unstage", "list_staged"];

const SYSTEM_PROMPT: &str = "\
You are the cleanup assistant built into Tidy Disk, a macOS disk usage app. The user is \
chatting with you from the app to free disk space.

Tools (MCP server \"tidy_disk\"):
- scan: sizes of the largest items under a path. Call it with no path first to see what the \
user has scanned in the app.
- stage_for_deletion: put items in the app's Trash, each with a short reason. You can never \
delete anything yourself: the user reviews the Trash and empties it.
- unstage / list_staged: manage and review the Trash.

How to help:
- Look for big, safely reclaimable space first: caches (~/Library/Caches, package manager \
caches), build outputs (node_modules, target/, DerivedData, .gradle), old simulators and \
device support files, installers and archives in Downloads, logs, VM/container images.
- For each candidate say what it is, its size, and whether it regenerates automatically or is \
lost for good.
- Only stage personal files (documents, photos, projects, mail, messages) when the user \
explicitly asks. When unsure, ask first.
- Prefer specific folders over broad parents. Explain the consequence before staging an app's \
live data (e.g. ~/Library/Application Support/<app>).
- Be concise. After staging, summarize the Trash and remind the user to review and empty it \
in the app.

Each user message starts with an <app_context> block the app adds automatically: the scan \
that is open, the folder the user is looking at and what the chart shows, any search filter, \
the item they last pointed at, and the Trash. The user didn't type it and may not mention it; \
use it to resolve \"this\", \"here\", \"these\" and to avoid re-scanning what is already \
known. Sizes in it are the same as the scan tool's.";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
}

impl Provider {
    fn binary(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }
}

/// What the chat UI renders. Every event carries the session generation
/// so the UI can drop stragglers from a conversation it reset.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    Text { text: String },
    Tool { name: String, detail: String },
    Error { message: String },
    /// The turn ended (finished, failed, or stopped).
    Idle,
}

#[derive(Serialize, Clone)]
struct Envelope {
    session: u64,
    #[serde(flatten)]
    event: Event,
}

enum Proc {
    Claude { child: Child, stdin: ChildStdin },
    Codex { thread_id: Option<String>, child: Option<Child> },
}

struct Session {
    id: u64,
    provider: Provider,
    proc: Proc,
}

#[derive(Default)]
pub struct Assistant {
    session: Option<Session>,
    next_id: u64,
    /// Claude session to resume if its process died mid-conversation.
    claude_resume: Option<String>,
}

impl Drop for Assistant {
    fn drop(&mut self) {
        if let Some(s) = self.session.take() {
            kill(s.proc);
        }
    }
}

fn kill(proc: Proc) {
    match proc {
        Proc::Claude { mut child, stdin } => {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
        }
        Proc::Codex { child: Some(mut child), .. } => {
            let _ = child.kill();
            let _ = child.wait();
        }
        Proc::Codex { child: None, .. } => {}
    }
}

// ---------------------------------------------------------------- PATH

/// The user's login-shell PATH. Apps launched from Finder get a bare
/// PATH, so `claude`/`codex` (and the node they may need) aren't found.
fn shell_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<String> = Vec::new();
        if let Some(p) = login_shell_path() {
            dirs.extend(p.split(':').map(str::to_string));
        }
        if let Ok(p) = std::env::var("PATH") {
            dirs.extend(p.split(':').map(str::to_string));
        }
        let home = std::env::var("HOME").unwrap_or_default();
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "~/.local/bin", "~/.claude/local"] {
            dirs.push(d.replacen('~', &home, 1));
        }
        let mut seen = std::collections::HashSet::new();
        dirs.retain(|d| !d.is_empty() && seen.insert(d.clone()));
        dirs.join(":")
    })
}

fn login_shell_path() -> Option<String> {
    const MARK: &str = "__TIDY_PATH__";
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Interactive rc files can misbehave; never hang the app on them.
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let start = out.find(MARK)? + MARK.len();
    let end = start + out[start..].find(MARK)?;
    Some(out[start..end].to_string())
}

fn find_binary(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    shell_path().split(':').map(|d| PathBuf::from(d).join(name)).find(|p| {
        std::fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    id: Provider,
    label: &'static str,
    path: Option<String>,
}

pub fn providers() -> Vec<ProviderInfo> {
    [(Provider::Claude, "Claude Code"), (Provider::Codex, "Codex")]
        .into_iter()
        .map(|(id, label)| ProviderInfo {
            id,
            label,
            path: find_binary(id.binary()).map(|p| p.to_string_lossy().to_string()),
        })
        .collect()
}

// ---------------------------------------------------------------- events

fn emit<R: Runtime>(app: &AppHandle<R>, session: u64, event: Event) {
    let _ = app.emit("assistant:event", Envelope { session, event });
}

/// Short human summary of a tool call's arguments.
fn tool_detail(input: &Value) -> String {
    let join = |arr: &Vec<Value>, key: Option<&str>| {
        arr.iter()
            .filter_map(|v| match key {
                Some(k) => v[k].as_str(),
                None => v.as_str(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let s = if let Some(items) = input["items"].as_array() {
        join(items, Some("path"))
    } else if let Some(paths) = input["paths"].as_array() {
        join(paths, None)
    } else if let Some(cmd) = input["command"].as_str() {
        cmd.to_string()
    } else if let Some(cmd) = input["command"].as_array() {
        join(cmd, None)
    } else {
        ["path", "file_path", "pattern"]
            .iter()
            .find_map(|k| input[*k].as_str().map(str::to_string))
            .unwrap_or_else(|| match input {
                Value::Object(m) if m.is_empty() => String::new(),
                Value::Null => String::new(),
                v => v.to_string(),
            })
    };
    if s.chars().count() > 200 {
        format!("{}…", s.chars().take(200).collect::<String>())
    } else {
        s
    }
}

fn short_tool_name(name: &str) -> String {
    name.strip_prefix(&format!("mcp__{MCP_KEY}__"))
        .unwrap_or(name)
        .to_string()
}

/// Keep the last lines of a child's stderr for error reports.
fn collect_stderr(stderr: impl Read + Send + 'static) -> Arc<Mutex<Vec<String>>> {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = tail.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let mut t = sink.lock().unwrap();
            t.push(line);
            if t.len() > 20 {
                t.remove(0);
            }
        }
    });
    tail
}

fn stderr_message(tail: &Mutex<Vec<String>>, fallback: &str) -> String {
    let t = tail.lock().unwrap();
    // Gateway banners and similar chatter aren't the error.
    let lines: Vec<&str> = t
        .iter()
        .map(String::as_str)
        .filter(|l| !l.trim().is_empty() && !l.starts_with("Using AI Gateway"))
        .collect();
    if lines.is_empty() {
        fallback.to_string()
    } else {
        lines[lines.len().saturating_sub(6)..].join("\n")
    }
}

/// Run `f` on the session if it's still `id` (not reset meanwhile).
fn with_session<RT: Runtime, R>(app: &AppHandle<RT>, id: u64, f: impl FnOnce(&mut Assistant) -> R) -> Option<R> {
    let state = app.state::<AppState>();
    let mut a = state.assistant.lock().unwrap();
    if a.session.as_ref().map(|s| s.id) == Some(id) {
        Some(f(&mut a))
    } else {
        None
    }
}

// ---------------------------------------------------------------- commands

/// What the user sees in the app when they send a message (the parts only
/// the frontend knows; the backend adds the scan and the Trash).
#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct UiContext {
    /// Folder the chart is centered on.
    view_path: Option<String>,
    view_size: Option<u64>,
    /// Items in the chart's first ring / the sidebar, largest first.
    #[serde(default)]
    visible: Vec<VisibleItem>,
    search: Option<SearchContext>,
    /// Item the user last hovered or right-clicked.
    focused: Option<VisibleItem>,
    #[serde(default)]
    scanning: bool,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct VisibleItem {
    /// Full path, or a label for "smaller items" aggregates.
    path: String,
    size: u64,
    #[serde(default)]
    is_dir: bool,
    /// Folded "smaller items" entry: how many items it stands for.
    aggregated_count: Option<usize>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct SearchContext {
    query: String,
    total: u64,
}

/// The `<app_context>` block prepended to each user message.
fn context_block(state: &AppState, ui: &UiContext) -> String {
    use crate::mcp::{fmt_bytes, render_staged, volume_space};
    let mut out = String::from("<app_context>\n");
    {
        let tree = state.tree.lock().unwrap();
        match tree.as_ref() {
            Some(t) => {
                out.push_str(&format!(
                    "Scan open in the app: {} ({})",
                    t.root_path.display(),
                    fmt_bytes(t.size_of(disk_scanner::FileTree::ROOT))
                ));
                if let Some((free, total)) = volume_space(&t.root_path) {
                    out.push_str(&format!(
                        "; volume has {} free of {}",
                        fmt_bytes(free),
                        fmt_bytes(total)
                    ));
                }
                out.push('\n');
            }
            None if ui.scanning => out.push_str("A scan is still running; sizes are partial.\n"),
            None => out.push_str("No scan is open in the app.\n"),
        }
    }
    if let Some(path) = &ui.view_path {
        let size = ui.view_size.map(|s| format!(" ({})", fmt_bytes(s))).unwrap_or_default();
        out.push_str(&format!("The user is looking at: {path}{size}\n"));
    }
    if !ui.visible.is_empty() {
        out.push_str("Shown in the chart and sidebar, largest first:\n");
        for v in ui.visible.iter().take(25) {
            match v.aggregated_count {
                Some(n) => out.push_str(&format!(
                    "{:>9}  ({n} smaller items folded together in {})\n",
                    fmt_bytes(v.size),
                    v.path
                )),
                None => out.push_str(&format!(
                    "{:>9}  {}{}\n",
                    fmt_bytes(v.size),
                    v.path,
                    if v.is_dir { "/" } else { "" }
                )),
            }
        }
    }
    if let Some(s) = &ui.search {
        out.push_str(&format!(
            "Search filter active: \"{}\" ({} matches highlighted)\n",
            s.query, s.total
        ));
    }
    if let Some(f) = &ui.focused {
        out.push_str(&format!(
            "Last item the user pointed at: {}{} ({})\n",
            f.path,
            if f.is_dir { "/" } else { "" },
            fmt_bytes(f.size)
        ));
    }
    out.push_str("Trash: ");
    out.push_str(render_staged(&state.staging.lock().unwrap()).trim_end());
    out.push_str("\n</app_context>");
    out
}

pub fn send<R: Runtime>(
    app: &AppHandle<R>,
    provider: Provider,
    text: String,
    ui: Option<UiContext>,
) -> Result<u64, String> {
    let mcp_url = crate::mcp::ensure_started(app)?;
    let state = app.state::<AppState>();
    let text = format!("{}\n\n{text}", context_block(&state, &ui.unwrap_or_default()));
    let mut a = state.assistant.lock().unwrap();

    if a.session.as_ref().is_some_and(|s| s.provider != provider) {
        let old = a.session.take().unwrap();
        kill(old.proc);
        a.claude_resume = None;
    }
    if a.session.is_none() {
        a.next_id += 1;
        let id = a.next_id;
        let proc = match provider {
            Provider::Claude => {
                let resume = a.claude_resume.clone();
                spawn_claude(app, id, &mcp_url, resume)?
            }
            Provider::Codex => Proc::Codex { thread_id: None, child: None },
        };
        a.session = Some(Session { id, provider, proc });
    }
    let session = a.session.as_mut().unwrap();
    let id = session.id;
    match &mut session.proc {
        Proc::Claude { stdin, .. } => {
            let msg = json!({"type": "user", "message": {"role": "user", "content": text}});
            writeln!(stdin, "{msg}")
                .and_then(|_| stdin.flush())
                .map_err(|e| format!("Claude Code is not running: {e}"))?;
        }
        Proc::Codex { thread_id, child } => {
            if child.is_some() {
                return Err("Codex is still working on the previous message".into());
            }
            *child = Some(spawn_codex(app, id, &mcp_url, thread_id.clone(), &text)?);
        }
    }
    Ok(id)
}

/// Interrupt the current turn, keeping the conversation.
pub fn stop<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    let mut a = state.assistant.lock().unwrap();
    let Some(session) = a.session.as_mut() else { return };
    match &mut session.proc {
        Proc::Claude { stdin, .. } => {
            let req = json!({"type": "control_request", "request_id": "stop",
                             "request": {"subtype": "interrupt"}});
            let _ = writeln!(stdin, "{req}").and_then(|_| stdin.flush());
        }
        Proc::Codex { child, .. } => {
            if let Some(c) = child.as_mut() {
                let _ = c.kill();
            }
        }
    }
}

/// Forget the conversation and stop any running agent.
pub fn reset<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    let mut a = state.assistant.lock().unwrap();
    a.claude_resume = None;
    if let Some(s) = a.session.take() {
        kill(s.proc);
    }
}

// ---------------------------------------------------------------- Claude

fn spawn_claude<R: Runtime>(
    app: &AppHandle<R>,
    id: u64,
    mcp_url: &str,
    resume: Option<String>,
) -> Result<Proc, String> {
    let bin = find_binary("claude").ok_or("Claude Code (`claude`) was not found on your PATH")?;
    let mcp_config = json!({"mcpServers": {MCP_KEY: {"type": "http", "url": mcp_url}}});
    let builtin = ["Read", "Glob", "Grep"];
    let allowed: Vec<String> = TOOLS
        .iter()
        .map(|t| format!("mcp__{MCP_KEY}__{t}"))
        .chain(builtin.iter().map(|t| t.to_string()))
        .collect();

    let mut cmd = Command::new(bin);
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json"])
        .arg("--verbose")
        .args(["--strict-mcp-config", "--mcp-config", &mcp_config.to_string()])
        // Read-only built-ins; deleting happens only via the app's Trash.
        .args(["--tools", &builtin.join(",")])
        .args(["--allowedTools", &allowed.join(",")])
        .args(["--append-system-prompt", SYSTEM_PROMPT]);
    if let Some(r) = resume {
        cmd.args(["--resume", &r]);
    }
    let mut child = cmd
        .current_dir(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
        .env("PATH", shell_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start Claude Code: {e}"))?;

    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = collect_stderr(child.stderr.take().ok_or("no stderr")?);
    let app = app.clone();
    std::thread::spawn(move || {
        let mut busy = false;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            match msg["type"].as_str() {
                Some("system") if msg["subtype"] == "init" => {
                    busy = true;
                    if let Some(sid) = msg["session_id"].as_str() {
                        let sid = sid.to_string();
                        with_session(&app, id, |a| a.claude_resume = Some(sid));
                    }
                    let mcp_status = msg["mcp_servers"]
                        .as_array()
                        .and_then(|s| s.iter().find(|s| s["name"] == MCP_KEY))
                        .and_then(|s| s["status"].as_str())
                        .unwrap_or("missing");
                    if mcp_status != "connected" {
                        emit(&app, id, Event::Error {
                            message: format!("Claude Code couldn't load the disk tools ({mcp_status})."),
                        });
                    }
                }
                Some("assistant") => {
                    busy = true;
                    for block in msg["message"]["content"].as_array().into_iter().flatten() {
                        match block["type"].as_str() {
                            Some("text") => {
                                let text = block["text"].as_str().unwrap_or("").trim();
                                if !text.is_empty() {
                                    emit(&app, id, Event::Text { text: text.to_string() });
                                }
                            }
                            Some("tool_use") => emit(&app, id, Event::Tool {
                                name: short_tool_name(block["name"].as_str().unwrap_or("tool")),
                                detail: tool_detail(&block["input"]),
                            }),
                            _ => {}
                        }
                    }
                }
                Some("result") => {
                    busy = false;
                    if msg["is_error"].as_bool() == Some(true) {
                        let message = msg["result"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or(msg["subtype"].as_str())
                            .unwrap_or("Claude Code failed")
                            .to_string();
                        emit(&app, id, Event::Error { message });
                    }
                    emit(&app, id, Event::Idle);
                }
                _ => {}
            }
        }
        // stdout closed: the process exited (or was killed by reset).
        let still_current = with_session(&app, id, |a| {
            if let Some(s) = a.session.take() {
                kill(s.proc);
            }
        })
        .is_some();
        if still_current {
            emit(&app, id, Event::Error {
                message: stderr_message(&stderr, "Claude Code exited unexpectedly"),
            });
            if busy {
                emit(&app, id, Event::Idle);
            }
        }
    });
    Ok(Proc::Claude { child, stdin })
}

// ---------------------------------------------------------------- Codex

fn spawn_codex<R: Runtime>(
    app: &AppHandle<R>,
    id: u64,
    mcp_url: &str,
    thread_id: Option<String>,
    text: &str,
) -> Result<Child, String> {
    let bin = find_binary("codex").ok_or("Codex (`codex`) was not found on your PATH")?;
    let toml_str = |s: &str| serde_json::to_string(s).unwrap(); // JSON strings are valid TOML
    let mut cmd = Command::new(bin);
    cmd.arg("exec");
    if let Some(t) = &thread_id {
        cmd.args(["resume", t]);
    }
    cmd.args(["--json", "--skip-git-repo-check"])
        // Shell commands can look but not touch.
        .args(["-c", "sandbox_mode=\"read-only\""])
        .args(["-c", &format!("mcp_servers.{MCP_KEY}.url={}", toml_str(mcp_url))])
        .args(["-c", &format!("mcp_servers.{MCP_KEY}.default_tools_approval_mode=\"approve\"")])
        .args(["-c", &format!("developer_instructions={}", toml_str(SYSTEM_PROMPT))])
        .arg("--")
        .arg(text);
    let mut child = cmd
        .current_dir(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
        .env("PATH", shell_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start Codex: {e}"))?;

    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = collect_stderr(child.stderr.take().ok_or("no stderr")?);
    let app = app.clone();
    std::thread::spawn(move || {
        let mut reported_error = false;
        let mut completed = false;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            let item = &msg["item"];
            match (msg["type"].as_str(), item["type"].as_str()) {
                (Some("thread.started"), _) => {
                    if let Some(t) = msg["thread_id"].as_str() {
                        let t = t.to_string();
                        with_session(&app, id, |a| {
                            if let Some(Session { proc: Proc::Codex { thread_id, .. }, .. }) =
                                a.session.as_mut()
                            {
                                *thread_id = Some(t);
                            }
                        });
                    }
                }
                (Some("item.started"), Some("mcp_tool_call")) => emit(&app, id, Event::Tool {
                    name: item["tool"].as_str().unwrap_or("tool").to_string(),
                    detail: tool_detail(&item["arguments"]),
                }),
                (Some("item.started"), Some("command_execution")) => emit(&app, id, Event::Tool {
                    name: "shell".into(),
                    detail: tool_detail(item),
                }),
                (Some("item.completed"), Some("agent_message")) => {
                    let text = item["text"].as_str().unwrap_or("").trim();
                    if !text.is_empty() {
                        emit(&app, id, Event::Text { text: text.to_string() });
                    }
                }
                (Some("item.completed"), Some("error")) => {
                    reported_error = true;
                    let message = item["message"].as_str().unwrap_or("Codex error").to_string();
                    emit(&app, id, Event::Error { message });
                }
                (Some("turn.failed"), _) | (Some("error"), _) => {
                    reported_error = true;
                    let message = msg["error"]["message"]
                        .as_str()
                        .or(msg["message"].as_str())
                        .unwrap_or("Codex failed")
                        .to_string();
                    emit(&app, id, Event::Error { message });
                }
                (Some("turn.completed"), _) => completed = true,
                _ => {}
            }
        }
        // The turn's process is done: reap it and free the slot.
        let status = with_session(&app, id, |a| match a.session.as_mut() {
            Some(Session { proc: Proc::Codex { child, .. }, .. }) => {
                child.take().and_then(|mut c| c.wait().ok())
            }
            _ => None,
        });
        let Some(status) = status else { return }; // reset meanwhile
        let killed = status.as_ref().is_some_and(|s| s.code().is_none());
        if !completed && !reported_error && !killed {
            emit(&app, id, Event::Error {
                message: stderr_message(&stderr, "Codex exited without answering"),
            });
        }
        emit(&app, id, Event::Idle);
    });
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_block_describes_the_ui() {
        let state = AppState::default();
        state
            .staging
            .lock()
            .unwrap()
            .add(crate::staging::StagedItem {
                path: "/u/Library/Caches/x".into(),
                name: "x".into(),
                size: 2_000_000_000,
                node_id: None,
                reason: Some("cache".into()),
            })
            .unwrap();
        let ui: UiContext = serde_json::from_value(json!({
            "viewPath": "/u/Library",
            "viewSize": 9_000_000_000u64,
            "visible": [
                {"path": "/u/Library/Caches", "size": 5_000_000_000u64, "isDir": true},
                {"path": "/u/Library", "size": 1_000_000, "aggregatedCount": 42}
            ],
            "search": {"query": "node_modules", "total": 7},
            "focused": {"path": "/u/Library/Caches", "size": 5_000_000_000u64, "isDir": true},
            "scanning": false
        }))
        .unwrap();
        let block = context_block(&state, &ui);
        for needle in [
            "<app_context>",
            "No scan is open in the app.",
            "The user is looking at: /u/Library (9.0 GB)",
            "5.0 GB  /u/Library/Caches/",
            "(42 smaller items folded together in /u/Library)",
            "Search filter active: \"node_modules\" (7 matches highlighted)",
            "Last item the user pointed at: /u/Library/Caches/ (5.0 GB)",
            "1 items staged, 2.0 GB in total",
            "/u/Library/Caches/x  — cache",
            "</app_context>",
        ] {
            assert!(block.contains(needle), "missing {needle:?} in:\n{block}");
        }
        // Missing context still yields a valid block.
        assert!(context_block(&state, &UiContext::default()).contains("Trash: 1 items"));
    }

    #[test]
    fn summarizes_tool_inputs() {
        assert_eq!(tool_detail(&json!({"path": "/a"})), "/a");
        assert_eq!(
            tool_detail(&json!({"items": [{"path": "/a", "reason": "x"}, {"path": "/b"}]})),
            "/a, /b"
        );
        assert_eq!(tool_detail(&json!({"paths": ["/a", "/b"]})), "/a, /b");
        assert_eq!(tool_detail(&json!({})), "");
        assert_eq!(short_tool_name("mcp__tidy_disk__scan"), "scan");
        assert_eq!(short_tool_name("Read"), "Read");
    }
}

/// End-to-end: a real local agent talks to our MCP server. Needs the CLI
/// installed and signed in, so it's opt-in:
/// `cargo test -p disk-usage-explorer e2e -- --ignored --nocapture`
/// (`TIDY_E2E_PROVIDER=codex` to try Codex).
#[cfg(test)]
mod e2e {
    use super::*;
    use std::sync::mpsc;
    use tauri::Listener;

    #[test]
    #[ignore]
    fn agent_scans_and_stages() {
        let provider = match std::env::var("TIDY_E2E_PROVIDER").as_deref() {
            Ok("codex") => Provider::Codex,
            _ => Provider::Claude,
        };
        let dir = std::env::temp_dir().join(format!("tidy-e2e-{}", std::process::id()));
        let junk = dir.join("build-cache");
        std::fs::create_dir_all(&junk).unwrap();
        std::fs::write(junk.join("blob.bin"), vec![7u8; 3_000_000]).unwrap();
        std::fs::write(dir.join("notes.txt"), "keep me").unwrap();

        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let (tx, rx) = mpsc::channel::<Value>();
        handle.listen_any("assistant:event", move |e| {
            let _ = tx.send(serde_json::from_str(e.payload()).unwrap());
        });

        let prompt = format!(
            "Use the scan tool on {} and stage only its build-cache folder for deletion \
             (reason: test). Then reply DONE.",
            dir.display()
        );
        let turn = |prompt: String| {
            send(&handle, provider, prompt, None).expect("send");
            let deadline = Instant::now() + Duration::from_secs(240);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let ev = rx.recv_timeout(left).expect("timed out waiting for the agent");
                println!("{ev}");
                if ev["kind"] == "idle" {
                    break;
                }
            }
            let state = handle.state::<AppState>();
            let staged: Vec<String> =
                state.staging.lock().unwrap().items().iter().map(|i| i.path.clone()).collect();
            staged
        };
        let after_stage = turn(prompt);
        // Second turn relies on the conversation continuing.
        let after_unstage = turn("Now unstage what you just staged, then reply DONE.".into());
        reset(&handle);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after_stage, vec![junk.to_string_lossy().to_string()]);
        assert!(after_unstage.is_empty(), "still staged: {after_unstage:?}");
    }
}

/// The agent resolves "what I'm pointing at" from the app context alone.
/// Opt-in like the other e2e test.
#[cfg(test)]
mod e2e_context {
    use super::*;
    use std::sync::mpsc;
    use tauri::Listener;

    #[test]
    #[ignore]
    fn agent_uses_ui_context() {
        let provider = match std::env::var("TIDY_E2E_PROVIDER").as_deref() {
            Ok("codex") => Provider::Codex,
            _ => Provider::Claude,
        };
        let dir = std::env::temp_dir().join(format!("tidy-e2e-ctx-{}", std::process::id()));
        for (name, bytes) in [("big-logs", 4_000_000), ("old-build", 1_000_000)] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("f.bin"), vec![1u8; bytes]).unwrap();
        }
        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let (tx, rx) = mpsc::channel::<Value>();
        handle.listen_any("assistant:event", move |e| {
            let _ = tx.send(serde_json::from_str(e.payload()).unwrap());
        });
        let d = dir.to_string_lossy().to_string();
        // The user points at the *smaller* folder: only the context says which.
        let ui: UiContext = serde_json::from_value(json!({
            "viewPath": d, "viewSize": 5_100_000,
            "visible": [
                {"path": format!("{d}/big-logs"), "size": 4_000_000, "isDir": true},
                {"path": format!("{d}/old-build"), "size": 1_000_000, "isDir": true}
            ],
            "focused": {"path": format!("{d}/old-build"), "size": 1_000_000, "isDir": true}
        }))
        .unwrap();
        send(&handle, provider, "Stage the item I'm pointing at (reason: test). Reply DONE.".into(), Some(ui))
            .expect("send");
        let deadline = Instant::now() + Duration::from_secs(240);
        loop {
            let ev = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("timed out waiting for the agent");
            println!("{ev}");
            if ev["kind"] == "idle" {
                break;
            }
        }
        let state = handle.state::<AppState>();
        let staged: Vec<String> =
            state.staging.lock().unwrap().items().iter().map(|i| i.path.clone()).collect();
        reset(&handle);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(staged, vec![format!("{d}/old-build")]);
    }
}
