//! Remote scanning agent: a single static binary copied to a Linux or
//! Windows host over SSH. Speaks newline-delimited JSON on stdin/stdout —
//! the same query surface the desktop app uses locally — while holding the
//! scanned tree in memory on the remote side, so only trimmed views cross
//! the wire.
//!
//! Requests:  {"id":1,"cmd":"scan","path":"/srv"}
//! Responses: {"id":1,"ok":true,"data":...} | {"id":1,"ok":false,"error":".."}
//! Pushes:    {"event":"progress",...} {"event":"done",...} {"event":"error",...}

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use disk_scanner::{
    analyze_clones, scan, CloneAnalysis, FileTree, NodeId, ScanHandle, ScanOptions, SubtreeOptions,
};
use serde_json::{json, Value};

#[derive(Default)]
struct State {
    tree: Mutex<Option<FileTree>>,
    clones: Mutex<Option<CloneAnalysis>>,
    handle: Mutex<Option<ScanHandle>>,
}

fn emit(line: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn opts_from(req: &Value) -> SubtreeOptions {
    SubtreeOptions {
        depth: req["depth"].as_u64().unwrap_or(15).min(16) as usize,
        min_fraction: req["minFraction"].as_f64().unwrap_or(0.005),
        capacity_bytes: req["capacityBytes"].as_u64(),
        ..Default::default()
    }
}

fn crumbs_json(pairs: Vec<(NodeId, String)>) -> Value {
    Value::Array(
        pairs
            .into_iter()
            .map(|(id, name)| json!({"id": id, "name": name}))
            .collect(),
    )
}

fn subtree_response(state: &State, req: &Value) -> Result<Value, String> {
    let node_id = req["nodeId"].as_u64().unwrap_or(0) as NodeId;
    let opts = opts_from(req);
    let shrink = req["shrinkClones"].as_bool().unwrap_or(false);
    {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            if (node_id as usize) >= tree.len() {
                return Err("Unknown node".into());
            }
            let clones = state.clones.lock().unwrap();
            let node = tree.subtree_with(node_id, opts, clones.as_ref(), shrink);
            let ancestors: Vec<(NodeId, String)> = tree
                .ancestors_of(node_id)
                .into_iter()
                .map(|id| (id, tree.name_of(id).to_string()))
                .collect();
            return Ok(json!({
                "node": node,
                "path": tree.path_of(node_id).to_string_lossy(),
                "ancestors": crumbs_json(ancestors),
            }));
        }
    }
    let handle = state.handle.lock().unwrap().clone();
    handle
        .and_then(|h| h.live_view(node_id, opts))
        .map(|(node, path, crumbs)| {
            json!({
                "node": node,
                "path": path.to_string_lossy(),
                "ancestors": crumbs_json(crumbs),
            })
        })
        .ok_or_else(|| "No scan loaded".to_string())
}

fn search_response(state: &State, req: &Value) -> Result<Value, String> {
    let query = req["query"].as_str().unwrap_or("").to_string();
    let view_root = req["viewRootId"].as_u64().unwrap_or(0) as NodeId;
    let opts = opts_from(req);
    let shrink = req["shrinkClones"].as_bool().unwrap_or(false);
    let view = {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            let clones = state.clones.lock().unwrap();
            tree.search_view(&query, view_root, opts, clones.as_ref(), shrink, 300)
        } else {
            let handle = state.handle.lock().unwrap().clone();
            handle
                .and_then(|h| h.live_search(&query, view_root, opts, 300))
                .ok_or("No scan loaded")?
        }
    };
    let m = |i: &disk_scanner::SearchMatchInfo| {
        json!({"id": i.id, "name": i.name, "size": i.size, "isDir": i.is_dir,
               "path": i.path.to_string_lossy()})
    };
    Ok(json!({
        "total": view.total,
        "matches": view.matches.iter().map(m).collect::<Vec<_>>(),
        "lit": view.lit,
        "aggregates": view.aggregates.iter().map(|a| json!({
            "parentId": a.parent,
            "matchedMembers": a.matched_members,
            "items": a.items.iter().map(m).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    }))
}

fn aggregate_response(state: &State, req: &Value) -> Result<Value, String> {
    let parent = req["parentId"].as_u64().unwrap_or(0) as NodeId;
    let view_root = req["viewRootId"].as_u64().unwrap_or(0) as NodeId;
    let opts = opts_from(req);
    let shrink = req["shrinkClones"].as_bool().unwrap_or(false);
    let mut items = {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            let clones = state.clones.lock().unwrap();
            tree.aggregate_children(parent, view_root, opts, clones.as_ref(), shrink)
        } else {
            let handle = state.handle.lock().unwrap().clone();
            handle
                .and_then(|h| h.live_aggregate(parent, view_root, opts))
                .ok_or("No scan loaded")?
        }
    };
    items.truncate(500);
    serde_json::to_value(items).map_err(|e| e.to_string())
}

fn start_scan(state: &Arc<State>, path: String) -> Result<Value, String> {
    if let Some(prev) = state.handle.lock().unwrap().take() {
        prev.cancel();
    }
    *state.tree.lock().unwrap() = None;
    // No shell is involved, so expand "~" ourselves; empty means "/".
    let home = || {
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| "/".to_string())
    };
    let path = match path.as_str() {
        "" => "/".to_string(),
        "~" => home(),
        p if p.starts_with("~/") => format!("{}/{}", home(), &p[2..]),
        p => p.to_string(),
    };
    let root = std::path::PathBuf::from(&path);
    if !root.exists() {
        return Err(format!("Path does not exist: {path}"));
    }
    let handle = ScanHandle::new();
    *state.handle.lock().unwrap() = Some(handle.clone());

    let progress = handle.clone();
    std::thread::spawn(move || loop {
        if progress.is_cancelled() {
            break;
        }
        let p = progress.progress();
        emit(&json!({"event":"progress","files":p.files,"dirs":p.dirs,
                     "bytes":p.bytes,"errors":p.errors}));
        std::thread::sleep(Duration::from_millis(200));
    });

    let state = state.clone();
    std::thread::spawn(move || {
        let result = scan(&root, ScanOptions::default(), &handle);
        let was_cancelled = handle.is_cancelled();
        handle.cancel();
        match result {
            Ok(tree) => {
                let (capacity, free) = disk_space(&tree.root_path);
                // Reflink/clone detection (XFS, btrfs — same analysis the
                // Mac uses for APFS clones) before the tree goes shared.
                let clones = analyze_clones(&tree, &Default::default());
                let done = json!({
                    "event": "done",
                    "rootPath": tree.root_path.to_string_lossy(),
                    "totalSize": tree.size_of(FileTree::ROOT),
                    "nodeCount": tree.len(),
                    "errorCount": tree.error_count,
                    "capacityBytes": capacity,
                    "freeBytes": free,
                    "cloneGroups": clones.groups.len(),
                    "cloneDuplicatedBytes": clones.duplicated_bytes(),
                });
                *state.tree.lock().unwrap() = Some(tree);
                *state.clones.lock().unwrap() = Some(clones);
                emit(&done);
            }
            Err(e) => {
                if !was_cancelled {
                    emit(&json!({"event":"error","message":e.to_string()}));
                }
            }
        }
    });
    Ok(Value::Null)
}

/// (capacity, free) of the filesystem holding `path`, via `df -kP`.
fn disk_space(path: &std::path::Path) -> (Option<u64>, Option<u64>) {
    let out = std::process::Command::new("df")
        .arg("-kP")
        .arg(path)
        .output();
    if let Ok(out) = out {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(line) = text.lines().nth(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 4 {
                    let total = cols[1].parse::<u64>().ok().map(|k| k * 1024);
                    let free = cols[3].parse::<u64>().ok().map(|k| k * 1024);
                    return (total, free);
                }
            }
        }
    }
    (None, None)
}

/// Permanently delete nodes (parallel across items and within each tree),
/// then detach the successful ones from the in-memory tree.
fn delete_nodes(state: &State, req: &Value) -> Result<Value, String> {
    let ids: Vec<NodeId> = req["nodeIds"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_u64()).map(|v| v as NodeId).collect())
        .unwrap_or_default();

    let paths: Vec<(NodeId, std::path::PathBuf)> = {
        let guard = state.tree.lock().unwrap();
        let tree = guard.as_ref().ok_or("Scan still in progress")?;
        ids.iter()
            .filter(|&&id| id != FileTree::ROOT && (id as usize) < tree.len())
            .map(|&id| (id, tree.path_of(id)))
            .collect()
    };

    let plain: Vec<std::path::PathBuf> = paths.iter().map(|(_, p)| p.clone()).collect();
    let results = disk_scanner::parallel_delete_many(&plain);

    let mut deleted = 0usize;
    let mut failed: Vec<String> = Vec::new();
    {
        let mut guard = state.tree.lock().unwrap();
        let tree = guard.as_mut().ok_or("No scan loaded")?;
        for ((id, path), result) in paths.iter().zip(results) {
            match result {
                Ok(()) => {
                    tree.detach(*id);
                    deleted += 1;
                }
                Err(e) => failed.push(format!("{}: {e}", path.to_string_lossy())),
            }
        }
        if deleted > 0 {
            if let Some(clones) = state.clones.lock().unwrap().as_mut() {
                clones.prune_unreachable(tree);
            }
        }
    }
    Ok(json!({"deleted": deleted, "failed": failed}))
}

fn node_path(state: &State, req: &Value) -> Result<Value, String> {
    let node_id = req["nodeId"].as_u64().unwrap_or(0) as NodeId;
    let guard = state.tree.lock().unwrap();
    if let Some(tree) = guard.as_ref() {
        if (node_id as usize) >= tree.len() {
            return Err("Unknown node".into());
        }
        return Ok(json!(tree.path_of(node_id).to_string_lossy()));
    }
    drop(guard);
    let handle = state.handle.lock().unwrap().clone();
    handle
        .and_then(|h| {
            h.live_view(
                node_id,
                SubtreeOptions {
                    depth: 0,
                    ..Default::default()
                },
            )
        })
        .map(|(_, path, _)| json!(path.to_string_lossy()))
        .ok_or_else(|| "No scan loaded".to_string())
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    if arg != "serve" {
        eprintln!("usage: disk-agent serve   (JSON-lines protocol on stdio)");
        std::process::exit(2);
    }
    // Handshake so the app can verify the pipe end-to-end.
    emit(&json!({"event":"ready","version":env!("CARGO_PKG_VERSION"),
                 "os": std::env::consts::OS, "arch": std::env::consts::ARCH}));

    let state = Arc::new(State::default());
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = req["id"].clone();
        let result = match req["cmd"].as_str().unwrap_or("") {
            "scan" => start_scan(&state, req["path"].as_str().unwrap_or("/").to_string()),
            "cancel" => {
                if let Some(h) = state.handle.lock().unwrap().take() {
                    h.cancel();
                }
                Ok(Value::Null)
            }
            "subtree" => subtree_response(&state, &req),
            "search" => search_response(&state, &req),
            "aggregate" => aggregate_response(&state, &req),
            "path" => node_path(&state, &req),
            "delete" => delete_nodes(&state, &req),
            other => Err(format!("unknown command: {other}")),
        };
        match result {
            Ok(data) => emit(&json!({"id": id, "ok": true, "data": data})),
            Err(e) => emit(&json!({"id": id, "ok": false, "error": e})),
        }
    }
}
