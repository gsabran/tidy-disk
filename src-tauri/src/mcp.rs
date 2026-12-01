//! A tiny in-process MCP server (Streamable HTTP transport, JSON responses
//! only) exposing the disk tools to the local AI assistant. It listens on
//! 127.0.0.1 with a random token in the URL path so other local processes
//! can't drive it. One request per connection keeps the HTTP side trivial.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};

use disk_scanner::{FileTree, NodeId, ScanHandle, ScanOptions};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Runtime};

use crate::staging::{StagedItem, Staging};
use crate::AppState;

pub const SERVER_NAME: &str = "tidy-disk";

/// Start this app's server once; returns its URL.
pub fn ensure_started<R: Runtime>(app: &AppHandle<R>) -> Result<String, String> {
    let state = app.state::<AppState>();
    let mut slot = state.mcp_url.lock().unwrap();
    if let Some(url) = slot.as_ref() {
        return Ok(url.clone());
    }
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = random_token()?;
    let url = format!("http://127.0.0.1:{port}/mcp/{token}");
    let endpoint = format!("/mcp/{token}");
    let app = app.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let app = app.clone();
            let endpoint = endpoint.clone();
            std::thread::spawn(move || {
                let _ = handle_connection(stream, &endpoint, &app);
            });
        }
    });
    *slot = Some(url.clone());
    Ok(url)
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// ---------------------------------------------------------------- HTTP

fn handle_connection<R: Runtime>(stream: TcpStream, endpoint: &str, app: &AppHandle<R>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();

    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length.min(4 << 20)];
    reader.read_exact(&mut body)?;

    let mut out = stream;
    if target != endpoint {
        return respond(&mut out, "404 Not Found", None);
    }
    if method != "POST" {
        // No server-initiated stream: clients fall back to POST-only.
        return respond(&mut out, "405 Method Not Allowed", None);
    }
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        let err = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}});
        return respond(&mut out, "400 Bad Request", Some(&err));
    };
    match handle_rpc(&msg, app) {
        Some(reply) => respond(&mut out, "200 OK", Some(&reply)),
        None => respond(&mut out, "202 Accepted", None),
    }
}

fn respond(out: &mut TcpStream, status: &str, body: Option<&Value>) -> std::io::Result<()> {
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let ctype = if body.is_empty() { "" } else { "Content-Type: application/json\r\n" };
    write!(
        out,
        "HTTP/1.1 {status}\r\n{ctype}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    out.flush()
}

// ---------------------------------------------------------------- JSON-RPC

/// Handle one JSON-RPC message; None for notifications.
fn handle_rpc<R: Runtime>(msg: &Value, app: &AppHandle<R>) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg["method"].as_str().unwrap_or("");
    let params = &msg["params"];
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-03-26"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_definitions()})),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match call_tool(name, &args, app) {
                Ok(t) => (t, false),
                Err(e) => (e, true),
            };
            Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
        }
        _ => Err(json!({"code": -32601, "message": format!("Method not found: {method}")})),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "scan",
            "description": "Show disk usage under a path: the largest items, biggest first, \
                with full paths. With no path, shows the root of the scan currently open in \
                the app. Paths inside that scan are answered instantly from it; other paths \
                are scanned on demand (can take a while for big trees). Sizes are allocated \
                bytes; APFS clones may free less than their size. Items already staged for \
                deletion are marked [staged].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Absolute path (~ allowed)."},
                    "depth": {"type": "integer", "minimum": 1, "maximum": 4,
                              "description": "Levels to expand (default 2)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50,
                              "description": "Largest children listed per folder (default 15)."}
                }
            }
        },
        {
            "name": "stage_for_deletion",
            "description": "Stage files or folders in the app's Trash. Nothing is deleted: \
                the user reviews the Trash and empties it themselves. Give every item a short \
                reason the user will see (what it is, why it's safe to remove).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {"type": "string", "description": "Absolute path (~ allowed)."},
                                "reason": {"type": "string"}
                            },
                            "required": ["path", "reason"]
                        }
                    }
                },
                "required": ["items"]
            }
        },
        {
            "name": "unstage",
            "description": "Remove items from the app's Trash (they will not be deleted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["paths"]
            }
        },
        {
            "name": "list_staged",
            "description": "List what is currently staged in the app's Trash (including items \
                the user staged by hand) and the total that emptying it would free.",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ])
}

fn call_tool<R: Runtime>(name: &str, args: &Value, app: &AppHandle<R>) -> Result<String, String> {
    let state = app.state::<AppState>();
    crate::ensure_local(&state, "The assistant")?;
    match name {
        "scan" => tool_scan(&state, args),
        "stage_for_deletion" => {
            let out = tool_stage(&state, args);
            crate::emit_staging(app, &state);
            out
        }
        "unstage" => {
            let out = tool_unstage(&state, args);
            crate::emit_staging(app, &state);
            out
        }
        "list_staged" => Ok(render_staged(&state.staging.lock().unwrap())),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

// ---------------------------------------------------------------- tools

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Expand `~`, require an absolute path, and normalize it (no trailing
/// slash, no `.`/`..`).
fn normalize(raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    let expanded = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let mut h = home().ok_or("HOME is not set")?.into_os_string();
            h.push(rest);
            PathBuf::from(h)
        }
        _ => PathBuf::from(raw),
    };
    if !expanded.is_absolute() {
        return Err(format!("{raw}: path must be absolute"));
    }
    let mut out = PathBuf::new();
    for c in expanded.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => return Err(format!("{raw}: '..' is not allowed")),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Containers that must never be staged as a whole (their contents can be).
fn protected(path: &Path) -> bool {
    const SYSTEM: &[&str] = &[
        "/", "/Users", "/Applications", "/Library", "/System", "/Volumes", "/private",
        "/usr", "/bin", "/sbin", "/etc", "/var", "/tmp", "/opt", "/cores",
    ];
    const HOME_DIRS: &[&str] = &[
        "", "Library", "Documents", "Desktop", "Downloads", "Pictures", "Movies", "Music",
        "Applications", "Public", ".ssh", ".config",
    ];
    if SYSTEM.iter().any(|p| path == Path::new(p)) {
        return true;
    }
    // OS-owned trees are off limits entirely.
    if path.starts_with("/System")
        || path.starts_with("/bin")
        || path.starts_with("/sbin")
        || (path.starts_with("/usr") && !path.starts_with("/usr/local"))
    {
        return true;
    }
    if let Some(h) = home() {
        if HOME_DIRS.iter().any(|d| path == h.join(d)) {
            return true;
        }
    }
    false
}

/// Bytes formatted like the UI (decimal units).
pub(crate) fn fmt_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn tool_scan(state: &AppState, args: &Value) -> Result<String, String> {
    let depth = args["depth"].as_u64().unwrap_or(2).clamp(1, 4) as usize;
    let limit = args["limit"].as_u64().unwrap_or(15).clamp(1, 50) as usize;
    let requested = args["path"].as_str().map(normalize).transpose()?;

    {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            let path = requested.clone().unwrap_or_else(|| tree.root_path.clone());
            if let Some(id) = tree.node_by_path(&path).filter(|&id| tree.is_reachable(id)) {
                let staging = state.staging.lock().unwrap();
                return Ok(render_tree(tree, id, depth, limit, &staging, true));
            }
        }
    }
    let path = requested.ok_or("No scan is open in the app; pass a path to scan.")?;
    let tree = disk_scanner::scan(&path, ScanOptions::default(), &ScanHandle::new())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let staging = state.staging.lock().unwrap();
    Ok(render_tree(&tree, FileTree::ROOT, depth, limit, &staging, false))
}

fn render_tree(
    tree: &FileTree,
    id: NodeId,
    depth: usize,
    limit: usize,
    staging: &Staging,
    from_app: bool,
) -> String {
    const LINE_BUDGET: usize = 400;
    let root = tree.path_of(id);
    let mut out = String::new();
    out.push_str(&format!(
        "{} — {}{}\n",
        root.display(),
        fmt_bytes(tree.size_of(id)),
        if from_app {
            " (from the scan open in the app)"
        } else {
            " (fresh scan; not shown in the app's chart)"
        }
    ));
    if let Some((free, total)) = volume_space(&root) {
        out.push_str(&format!("Volume: {} free of {}\n", fmt_bytes(free), fmt_bytes(total)));
    }
    if from_app && tree.error_count > 0 && id == FileTree::ROOT {
        out.push_str(&format!("{} items were unreadable (permissions) and skipped\n", tree.error_count));
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        tree: &FileTree,
        id: NodeId,
        level: usize,
        depth: usize,
        limit: usize,
        staging: &Staging,
        lines: &mut usize,
        out: &mut String,
    ) {
        let mut kids: Vec<NodeId> = tree.children_of(id).to_vec();
        kids.sort_by_key(|&k| std::cmp::Reverse(tree.size_of(k)));
        let indent = "  ".repeat(level);
        for (shown, &k) in kids.iter().enumerate() {
            if shown >= limit || *lines >= LINE_BUDGET {
                let rest = &kids[shown..];
                let size: u64 = rest.iter().map(|&r| tree.size_of(r)).sum();
                out.push_str(&format!(
                    "{indent}… {} more items, {}\n",
                    rest.len(),
                    fmt_bytes(size)
                ));
                *lines += 1;
                return;
            }
            let path = tree.path_of(k);
            let staged = if staging.covering(&path).is_some() { " [staged]" } else { "" };
            let slash = if tree.is_dir(k) { "/" } else { "" };
            out.push_str(&format!(
                "{indent}{:>9}  {}{slash}{staged}\n",
                fmt_bytes(tree.size_of(k)),
                path.display()
            ));
            *lines += 1;
            if tree.is_dir(k) && level < depth && staged.is_empty() {
                walk(tree, k, level + 1, depth, limit, staging, lines, out);
            }
        }
    }
    let mut lines = 0;
    walk(tree, id, 1, depth, limit, staging, &mut lines, &mut out);
    out
}

pub(crate) fn volume_space(path: &Path) -> Option<(u64, u64)> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| (d.available_space(), d.total_space()))
}

fn tool_stage(state: &AppState, args: &Value) -> Result<String, String> {
    let items = args["items"].as_array().ok_or("`items` must be an array")?;
    let mut lines = Vec::new();
    let mut ok = 0;
    for it in items {
        let raw = it["path"].as_str().unwrap_or("");
        let reason = it["reason"].as_str().map(str::to_string).filter(|r| !r.is_empty());
        match stage_one(state, raw, reason) {
            Ok(size) => {
                ok += 1;
                lines.push(format!("staged {raw} ({})", fmt_bytes(size)));
            }
            Err(e) => lines.push(format!("NOT staged {raw}: {e}")),
        }
    }
    let staging = state.staging.lock().unwrap();
    lines.push(format!(
        "Trash now holds {} items, {} in total. The user must empty it in the app to delete.",
        staging.items().len(),
        fmt_bytes(staging.total())
    ));
    let text = lines.join("\n");
    if ok == 0 && !items.is_empty() {
        Err(text)
    } else {
        Ok(text)
    }
}

fn stage_one(state: &AppState, raw: &str, reason: Option<String>) -> Result<u64, String> {
    let path = normalize(raw)?;
    if protected(&path) {
        return Err("protected location; stage specific items inside it instead".into());
    }
    let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;

    let in_tree = {
        let guard = state.tree.lock().unwrap();
        guard.as_ref().and_then(|tree| {
            if path == tree.root_path {
                return Some(Err("that is the root of the open scan".to_string()));
            }
            tree.node_by_path(&path)
                .filter(|&id| tree.is_reachable(id))
                .map(|id| Ok((id, tree.size_of(id))))
        })
    };
    let (node_id, size) = match in_tree.transpose()? {
        Some((id, size)) => (Some(id), size),
        None if meta.is_dir() => {
            let tree = disk_scanner::scan(&path, ScanOptions::default(), &ScanHandle::new())
                .map_err(|e| e.to_string())?;
            (None, tree.size_of(FileTree::ROOT))
        }
        None => {
            use std::os::unix::fs::MetadataExt;
            (None, meta.blocks() * 512)
        }
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    state.staging.lock().unwrap().add(StagedItem {
        path: path.to_string_lossy().to_string(),
        name,
        size,
        node_id,
        reason,
    })?;
    Ok(size)
}

fn tool_unstage(state: &AppState, args: &Value) -> Result<String, String> {
    let paths = args["paths"].as_array().ok_or("`paths` must be an array")?;
    let mut staging = state.staging.lock().unwrap();
    let mut lines = Vec::new();
    for p in paths {
        let raw = p.as_str().unwrap_or("");
        let removed = normalize(raw)
            .map(|path| staging.remove(&path.to_string_lossy()))
            .unwrap_or(false);
        lines.push(if removed {
            format!("unstaged {raw}")
        } else {
            format!("{raw} was not staged")
        });
    }
    lines.push(format!(
        "Trash now holds {} items, {} in total.",
        staging.items().len(),
        fmt_bytes(staging.total())
    ));
    Ok(lines.join("\n"))
}

pub(crate) fn render_staged(staging: &Staging) -> String {
    if staging.items().is_empty() {
        return "The Trash is empty.".into();
    }
    let mut out = format!(
        "{} items staged, {} in total:\n",
        staging.items().len(),
        fmt_bytes(staging.total())
    );
    for i in staging.items() {
        out.push_str(&format!("{:>9}  {}", fmt_bytes(i.size), i.path));
        if let Some(r) = &i.reason {
            out.push_str(&format!("  — {r}"));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_paths() {
        let h = home().unwrap();
        assert_eq!(normalize("~/a/./b/").unwrap(), h.join("a/b"));
        assert_eq!(normalize("/x/y/").unwrap(), PathBuf::from("/x/y"));
        assert!(normalize("rel/path").is_err());
        assert!(normalize("/a/../b").is_err());
        assert!(normalize("~other/x").is_err());
    }

    #[test]
    fn protected_paths() {
        let h = home().unwrap();
        assert!(protected(Path::new("/")));
        assert!(protected(Path::new("/System/Library/Caches")));
        assert!(protected(Path::new("/usr/lib")));
        assert!(!protected(Path::new("/usr/local/Cellar/foo")));
        assert!(protected(&h));
        assert!(protected(&h.join("Library")));
        assert!(!protected(&h.join("Library/Caches")));
    }
}
