mod assistant;
mod mcp;
mod remote;
mod ssh_config;
mod staging;
#[cfg(target_os = "macos")]
mod watcher;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use disk_scanner::{
    analyze_clones, scan, CloneAnalysis, FileTree, NodeId, ScanHandle, ScanOptions, SearchView,
    SubtreeNode, SubtreeOptions,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Default)]
struct AppState {
    tree: Mutex<Option<FileTree>>,
    clones: Mutex<Option<CloneAnalysis>>,
    scan_handle: Mutex<Option<ScanHandle>>,
    unique_handle: Mutex<Option<ScanHandle>>,
    remote: Mutex<Option<remote::Remote>>,
    #[cfg(target_os = "macos")]
    watcher: Mutex<Option<watcher::Watcher>>,
    /// The in-app Trash, shared by the UI and the assistant.
    staging: Mutex<staging::Staging>,
    assistant: Mutex<assistant::Assistant>,
    /// URL of the assistant's tool server, once started.
    mcp_url: Mutex<Option<String>>,
}

/// Tell the UI the Trash changed.
fn emit_staging<R: tauri::Runtime>(app: &AppHandle<R>, state: &AppState) {
    let items = state.staging.lock().unwrap().items().to_vec();
    let _ = app.emit("trash:changed", items);
}

/// Node ids are per-scan: a new or dropped scan empties the Trash.
fn clear_staging(app: &AppHandle, state: &AppState) {
    state.staging.lock().unwrap().clear();
    emit_staging(app, state);
}

/// Route a request to the remote agent if a remote session is active.
fn remote_call(
    state: &AppState,
    req: serde_json::Value,
) -> Option<Result<serde_json::Value, String>> {
    let guard = state.remote.lock().unwrap();
    guard
        .as_ref()
        .map(|r| r.call(req, Duration::from_secs(60)))
}

fn stop_watcher(state: &AppState) {
    #[cfg(target_os = "macos")]
    {
        *state.watcher.lock().unwrap() = None;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = state;
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Volume {
    name: String,
    path: String,
    total_bytes: u64,
    free_bytes: u64,
    removable: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ScanDone {
    root_path: String,
    total_size: u64,
    node_count: usize,
    error_count: u64,
    /// Full size of the volume, when scanning one (chart's full circle).
    capacity_bytes: Option<u64>,
    free_bytes: Option<u64>,
    /// Number of APFS clone groups detected post-scan.
    clone_groups: usize,
    /// Bytes counted more than once because of clone copies.
    clone_duplicated_bytes: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Crumb {
    id: NodeId,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubtreeResponse {
    node: SubtreeNode,
    path: String,
    ancestors: Vec<Crumb>,
}

fn volume_free_bytes(path: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// `~/Library/Application Support/<bundle id>/settings.json`
fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("settings.json"))
}

#[tauri::command]
fn load_settings(app: AppHandle) -> Result<Option<String>, String> {
    let path = settings_path(&app)?;
    match std::fs::read_to_string(&path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
fn save_settings(app: AppHandle, json: String) -> Result<(), String> {
    let path = settings_path(&app)?;
    std::fs::write(&path, json).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_volumes() -> Vec<Volume> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut seen = std::collections::HashSet::new();
    disks
        .iter()
        .filter(|d| {
            let mp = d.mount_point().to_string_lossy().to_string();
            // Hide APFS system snapshots and other noise; keep / and /Volumes/*
            (mp == "/" || mp.starts_with("/Volumes/")) && seen.insert(mp)
        })
        .map(|d| {
            let mount = d.mount_point().to_path_buf();
            let name = if mount == Path::new("/") {
                "Macintosh HD".to_string()
            } else {
                mount
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| mount.to_string_lossy().to_string())
            };
            Volume {
                name,
                path: mount.to_string_lossy().to_string(),
                total_bytes: d.total_space(),
                free_bytes: d.available_space(),
                removable: d.is_removable(),
            }
        })
        .collect()
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The Finder icon for a path (volume, folder, ...), as a PNG data URL.
/// Rendered once via NSWorkspace (JXA) and cached in the temp dir.
#[tauri::command]
fn volume_icon(path: String) -> Result<String, String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    let cache = std::env::temp_dir().join(format!("disk-usage-icon-{:x}.png", hasher.finish()));

    if !cache.exists() {
        let path_json = serde_json::to_string(&path).map_err(|e| e.to_string())?;
        let out_json = serde_json::to_string(&cache.to_string_lossy()).map_err(|e| e.to_string())?;
        let script = format!(
            r#"ObjC.import("AppKit");
const img = $.NSWorkspace.sharedWorkspace.iconForFile({path_json});
img.setSize($.NSMakeSize(64, 64));
const rep = $.NSBitmapImageRep.imageRepWithData(img.TIFFRepresentation);
const png = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $.NSDictionary.dictionary);
png.writeToFileAtomically({out_json}, true);"#
        );
        let status = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .output()
            .map_err(|e| e.to_string())?;
        if !status.status.success() {
            return Err(String::from_utf8_lossy(&status.stderr).to_string());
        }
    }
    let bytes = std::fs::read(&cache).map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", base64_encode(&bytes)))
}

#[tauri::command]
fn start_scan(
    path: String,
    capacity_bytes: Option<u64>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    // Local scan replaces any remote session, in-flight scan, and watcher
    *state.remote.lock().unwrap() = None;
    stop_watcher(&state);
    clear_staging(&app, &state);
    if let Some(prev) = state.scan_handle.lock().unwrap().take() {
        prev.cancel();
    }

    let handle = ScanHandle::new();
    *state.scan_handle.lock().unwrap() = Some(handle.clone());

    let root = PathBuf::from(&path);
    if !root.exists() {
        return Err(format!("Path does not exist: {}", path));
    }

    // Progress emitter: polls the shared counters until the scan thread
    // ends. The frontend polls get_subtree/search_view directly against
    // the live arena for its view, so no snapshot events are needed.
    // capacity_bytes rides into the ScanDone event below.
    let progress_handle = handle.clone();
    let progress_app = app.clone();
    std::thread::spawn(move || loop {
        if progress_handle.is_cancelled() {
            break;
        }
        let _ = progress_app.emit("scan:progress", progress_handle.progress());
        std::thread::sleep(Duration::from_millis(100));
    });

    std::thread::spawn(move || {
        let result = scan(&root, ScanOptions::default(), &handle);
        // Stop the progress emitter loop
        let was_cancelled = handle.is_cancelled();
        handle.cancel();
        match result {
            Ok(tree) => {
                // Clone detection runs on the owned tree before it enters
                // shared state, so navigation never blocks on it.
                let clone_analysis = analyze_clones(&tree, &Default::default());
                let done = ScanDone {
                    root_path: tree.root_path.to_string_lossy().to_string(),
                    total_size: tree.size_of(FileTree::ROOT),
                    node_count: tree.len(),
                    error_count: tree.error_count,
                    capacity_bytes,
                    free_bytes: volume_free_bytes(&tree.root_path),
                    clone_groups: clone_analysis.groups.len(),
                    clone_duplicated_bytes: clone_analysis.duplicated_bytes(),
                };
                let state = app.state::<AppState>();
                *state.tree.lock().unwrap() = Some(tree);
                *state.clones.lock().unwrap() = Some(clone_analysis);
                let _ = app.emit("scan:done", done);
            }
            Err(e) => {
                if !was_cancelled {
                    let _ = app.emit("scan:error", e.to_string());
                }
            }
        }
    });

    Ok(())
}

/// Enable/disable live watching of the scanned root: filesystem changes
/// stream in via FSEvents and the in-memory tree is patched in place.
#[tauri::command]
fn set_watch(enabled: bool, app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if enabled { ensure_local(&state, "Watching")?; }
    stop_watcher(&state);
    if !enabled {
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("Watching is only supported on macOS".into())
    }
    #[cfg(target_os = "macos")]
    {
        let root = {
            let guard = state.tree.lock().unwrap();
            guard.as_ref().ok_or("No scan loaded")?.root_path.clone()
        };
        let (tx, rx) = std::sync::mpsc::channel::<Vec<watcher::Change>>();
        let w = watcher::start(&root, tx)?;
        *state.watcher.lock().unwrap() = Some(w);

        // Updater: applies each batch of changed directories to the tree
        // and tells the frontend to refresh. Ends when the watcher drops.
        std::thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut changes = first;
                // Coalesce whatever else is already queued.
                while let Ok(more) = rx.try_recv() {
                    changes.extend(more);
                }
                let mut lost = false;
                changes.sort_by(|a, b| a.0.len().cmp(&b.0.len())); // shallow first
                changes.dedup_by(|a, b| a.0 == b.0);

                let state = app.state::<AppState>();
                {
                    let mut guard = state.tree.lock().unwrap();
                    let Some(tree) = guard.as_mut() else { break };
                    for (path, flags) in &changes {
                        if flags & (watcher::FLAG_USER_DROPPED | watcher::FLAG_KERNEL_DROPPED) != 0
                        {
                            lost = true;
                        }
                        let recursive = flags & watcher::FLAG_MUST_SCAN_SUBDIRS != 0;
                        tree.refresh_dir(Path::new(path.trim_end_matches('/')), recursive);
                    }
                    if let Some(clones) = state.clones.lock().unwrap().as_mut() {
                        clones.prune_unreachable(tree);
                    }
                }
                let _ = app.emit("tree:updated", ());
                if lost {
                    let _ = app.emit("watch:lost", ());
                }
            }
        });
        Ok(())
    }
}

#[tauri::command]
fn cancel_scan(state: State<'_, AppState>) {
    let _ = remote_call(&state, serde_json::json!({"cmd":"cancel"}));
    if let Some(handle) = state.scan_handle.lock().unwrap().take() {
        handle.cancel();
    }
}

/// True while a remote session is active (some actions are local-only).
fn ensure_local(state: &AppState, action: &str) -> Result<(), String> {
    if state.remote.lock().unwrap().is_some() {
        return Err(format!("{action} is not available for remote scans"));
    }
    Ok(())
}

/// Drop the kept scan result (frees the in-memory tree).
#[tauri::command]
fn forget_scan(app: AppHandle, state: State<'_, AppState>) {
    *state.remote.lock().unwrap() = None;
    stop_watcher(&state);
    clear_staging(&app, &state);
    if let Some(handle) = state.scan_handle.lock().unwrap().take() {
        handle.cancel();
    }
    *state.tree.lock().unwrap() = None;
    *state.clones.lock().unwrap() = None;
}

/// Eject a removable volume / disk image via diskutil.
#[tauri::command]
fn eject_volume(path: String) -> Result<(), String> {
    let out = Command::new("diskutil")
        .args(["eject", &path])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    Command::new("open")
        .arg("-R")
        .arg(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn get_subtree(
    node_id: NodeId,
    depth: Option<usize>,
    min_fraction: Option<f64>,
    capacity_bytes: Option<u64>,
    shrink_clones: Option<bool>,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    if let Some(result) = remote_call(
        &state,
        serde_json::json!({"cmd":"subtree","nodeId":node_id,"depth":depth,
                           "minFraction":min_fraction,"capacityBytes":capacity_bytes,
                           "shrinkClones":shrink_clones}),
    ) {
        return result;
    }
    let opts = SubtreeOptions {
        depth: depth.unwrap_or(15).min(16),
        min_fraction: min_fraction.unwrap_or(0.005),
        capacity_bytes,
        ..Default::default()
    };
    {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            if (node_id as usize) >= tree.len() {
                return Err("Unknown node".into());
            }
            let clones_guard = state.clones.lock().unwrap();
            let node = tree.subtree_with(
                node_id,
                opts,
                clones_guard.as_ref(),
                shrink_clones.unwrap_or(false),
            );
            let ancestors = tree
                .ancestors_of(node_id)
                .into_iter()
                .map(|id| Crumb {
                    id,
                    name: tree.name_of(id).to_string(),
                })
                .collect();
            return serde_json::to_value(SubtreeResponse {
                node,
                path: tree.path_of(node_id).to_string_lossy().to_string(),
                ancestors,
            })
            .map_err(|e| e.to_string());
        }
    }
    // Scan in progress: serve the live partial tree.
    live_subtree_response(&state, node_id, opts)
        .ok_or_else(|| "No scan loaded".to_string())
        .and_then(|r| serde_json::to_value(r).map_err(|e| e.to_string()))
}

/// Serve a view from the live scan-in-progress arena.
fn live_subtree_response(
    state: &AppState,
    node_id: NodeId,
    opts: SubtreeOptions,
) -> Option<SubtreeResponse> {
    let handle = state.scan_handle.lock().unwrap().clone()?;
    let (node, path, crumbs) = handle.live_view(node_id, opts)?;
    Some(SubtreeResponse {
        node,
        path: path.to_string_lossy().to_string(),
        ancestors: crumbs
            .into_iter()
            .map(|(id, name)| Crumb { id, name })
            .collect(),
    })
}

/// Items folded into a "smaller objects" aggregate under `parent_id`,
/// for the view rooted at `view_root_id` (same threshold rules), sorted
/// by size descending. Capped to keep hover payloads small.
#[tauri::command]
fn aggregate_items(
    parent_id: NodeId,
    view_root_id: NodeId,
    min_fraction: Option<f64>,
    capacity_bytes: Option<u64>,
    shrink_clones: Option<bool>,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    if let Some(result) = remote_call(
        &state,
        serde_json::json!({"cmd":"aggregate","parentId":parent_id,"viewRootId":view_root_id,
                           "minFraction":min_fraction,"capacityBytes":capacity_bytes,
                           "shrinkClones":shrink_clones}),
    ) {
        return result;
    }
    let opts = SubtreeOptions {
        min_fraction: min_fraction.unwrap_or(0.005),
        capacity_bytes,
        ..Default::default()
    };
    let mut items = {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            if (parent_id as usize) >= tree.len() || (view_root_id as usize) >= tree.len() {
                return Err("Unknown node".into());
            }
            let clones_guard = state.clones.lock().unwrap();
            tree.aggregate_children(
                parent_id,
                view_root_id,
                opts,
                clones_guard.as_ref(),
                shrink_clones.unwrap_or(false),
            )
        } else {
            let handle = state.scan_handle.lock().unwrap().clone();
            handle
                .and_then(|h| h.live_aggregate(parent_id, view_root_id, opts))
                .ok_or("No scan loaded")?
        }
    };
    items.truncate(500);
    serde_json::to_value(items).map_err(|e| e.to_string())
}

/// Absolute path of a node, from the finished tree, the live scan, or the
/// remote agent.
fn resolve_path(state: &AppState, node_id: NodeId) -> Result<PathBuf, String> {
    if let Some(result) = remote_call(state, serde_json::json!({"cmd":"path","nodeId":node_id})) {
        return result.and_then(|v| {
            v.as_str()
                .map(PathBuf::from)
                .ok_or_else(|| "bad remote path".to_string())
        });
    }
    {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            if (node_id as usize) >= tree.len() {
                return Err("Unknown node".into());
            }
            return Ok(tree.path_of(node_id));
        }
    }
    let handle = state.scan_handle.lock().unwrap().clone();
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
        .map(|(_, path, _)| path)
        .ok_or_else(|| "No scan loaded".to_string())
}

#[tauri::command]
fn node_path(node_id: NodeId, state: State<'_, AppState>) -> Result<String, String> {
    Ok(resolve_path(&state, node_id)?.to_string_lossy().to_string())
}

/// Copy a node's absolute path to the system clipboard.
#[tauri::command]
fn copy_path(node_id: NodeId, state: State<'_, AppState>) -> Result<(), String> {
    use std::io::Write;
    let path = resolve_path(&state, node_id)?;
    let mut child = Command::new("pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .as_mut()
        .ok_or("pbcopy stdin unavailable")?
        .write_all(path.to_string_lossy().as_bytes())
        .map_err(|e| e.to_string())?;
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchMatch {
    id: NodeId,
    name: String,
    size: u64,
    is_dir: bool,
    path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchAggregate {
    parent_id: NodeId,
    matched_members: u32,
    items: Vec<SearchMatch>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    /// Total matching entries in the whole tree.
    total: u64,
    matches: Vec<SearchMatch>,
    /// Rendered arcs that are themselves matches (parents excluded).
    lit: Vec<NodeId>,
    /// "Smaller items" aggregates of the view that contain matches.
    aggregates: Vec<SearchAggregate>,
}

fn to_search_response(view: SearchView) -> SearchResponse {
    let conv = |m: disk_scanner::SearchMatchInfo| SearchMatch {
        id: m.id,
        name: m.name,
        size: m.size,
        is_dir: m.is_dir,
        path: m.path.to_string_lossy().to_string(),
    };
    SearchResponse {
        total: view.total,
        matches: view.matches.into_iter().map(conv).collect(),
        lit: view.lit,
        aggregates: view
            .aggregates
            .into_iter()
            .map(|a| SearchAggregate {
                parent_id: a.parent,
                matched_members: a.matched_members,
                items: a.items.into_iter().map(conv).collect(),
            })
            .collect(),
    }
}

#[tauri::command]
fn search_view(
    query: String,
    view_root_id: NodeId,
    min_fraction: Option<f64>,
    capacity_bytes: Option<u64>,
    shrink_clones: Option<bool>,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    if let Some(result) = remote_call(
        &state,
        serde_json::json!({"cmd":"search","query":query,"viewRootId":view_root_id,
                           "minFraction":min_fraction,"capacityBytes":capacity_bytes,
                           "shrinkClones":shrink_clones}),
    ) {
        return result;
    }
    let opts = SubtreeOptions {
        min_fraction: min_fraction.unwrap_or(0.005),
        capacity_bytes,
        ..Default::default()
    };
    let view = {
        let guard = state.tree.lock().unwrap();
        if let Some(tree) = guard.as_ref() {
            if (view_root_id as usize) >= tree.len() {
                return Err("Unknown node".into());
            }
            let clones_guard = state.clones.lock().unwrap();
            tree.search_view(
                &query,
                view_root_id,
                opts,
                clones_guard.as_ref(),
                shrink_clones.unwrap_or(false),
                300,
            )
        } else {
            let handle = state.scan_handle.lock().unwrap().clone();
            handle
                .and_then(|h| h.live_search(&query, view_root_id, opts, 300))
                .ok_or("No scan loaded")?
        }
    };
    serde_json::to_value(to_search_response(view)).map_err(|e| e.to_string())
}

const KEYCHAIN_SERVICE: &str = "disk-usage-explorer-ssh";

/// Password for a host from the login Keychain, if one was saved.
fn keychain_get(host: &str) -> Option<String> {
    let out = Command::new("security")
        .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", host, "-w"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let pw = String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string();
    (!pw.is_empty()).then_some(pw)
}

/// Save (or clear) a host's SSH password in the login Keychain. Passwords
/// never go into settings.json.
#[tauri::command]
fn set_host_password(host: String, password: Option<String>) -> Result<(), String> {
    match password.filter(|p| !p.is_empty()) {
        Some(pw) => {
            let out = Command::new("security")
                .args([
                    "add-generic-password",
                    "-s",
                    KEYCHAIN_SERVICE,
                    "-a",
                    &host,
                    "-w",
                    &pw,
                    "-U", // update if it already exists
                ])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
            }
        }
        None => {
            let _ = Command::new("security")
                .args(["delete-generic-password", "-s", KEYCHAIN_SERVICE, "-a", &host])
                .output();
        }
    }
    Ok(())
}

#[tauri::command]
fn has_host_password(host: String) -> bool {
    keychain_get(&host).is_some()
}

/// Default directory for the SSH key picker.
#[tauri::command]
fn ssh_dir() -> String {
    std::env::var("HOME")
        .map(|h| format!("{h}/.ssh"))
        .unwrap_or_else(|_| "/".to_string())
}

/// Concrete host aliases from ~/.ssh/config, suggested in the add-host form.
#[tauri::command]
fn ssh_config_hosts() -> Vec<ssh_config::SshConfigHost> {
    match std::env::var("HOME") {
        Ok(home) => ssh_config::load(Path::new(&home)),
        Err(_) => Vec::new(),
    }
}

/// Auth for a host: caller-provided identity file + Keychain password.
fn auth_for(host: &str, key_path: Option<String>) -> remote::SshAuth {
    remote::SshAuth {
        key_path: key_path.filter(|k| !k.is_empty()),
        password: keychain_get(host),
    }
}

/// Filesystems of a remote host (via `df -kP`), shaped like local volumes
/// so the picker renders them with the same cards.
#[tauri::command]
async fn remote_volumes(host: String, key_path: Option<String>) -> Result<Vec<Volume>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let auth = auth_for(&host, key_path);
        // Remote scans always cover the whole disk: one card per host,
        // summarizing the root filesystem (sizes 0 when df is missing).
        let mut volume = Volume {
            name: "Entire disk".to_string(),
            path: "/".to_string(),
            total_bytes: 0,
            free_bytes: 0,
            removable: false,
        };
        if let Ok(out) = remote::ssh_output(&host, "df -kP /", &auth) {
            if let Some(line) = out.lines().nth(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 4 {
                    volume.total_bytes = cols[1].parse::<u64>().unwrap_or(0) * 1024;
                    volume.free_bytes = cols[3].parse::<u64>().unwrap_or(0) * 1024;
                }
            }
        }
        Ok(vec![volume])
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Start a remote scan over SSH, deploying the bundled agent if needed.
#[tauri::command]
async fn remote_scan(
    host: String,
    path: String,
    key_path: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    stop_watcher(&state);
    clear_staging(&app, &state);
    if let Some(prev) = state.scan_handle.lock().unwrap().take() {
        prev.cancel();
    }
    *state.tree.lock().unwrap() = None;
    *state.clones.lock().unwrap() = None;

    let needs_connect = {
        let guard = state.remote.lock().unwrap();
        !matches!(guard.as_ref(), Some(r) if r.host == host)
    };
    if needs_connect {
        *state.remote.lock().unwrap() = None;
        let app2 = app.clone();
        let host2 = host.clone();
        let auth = auth_for(&host, key_path);
        let conn =
            tauri::async_runtime::spawn_blocking(move || remote::connect(&app2, &host2, &auth))
                .await
                .map_err(|e| e.to_string())??;
        *state.remote.lock().unwrap() = Some(conn);
    }
    remote_call(&state, serde_json::json!({"cmd":"scan","path":path}))
        .ok_or("not connected")??;
    Ok(())
}

#[tauri::command]
fn remote_disconnect(state: State<'_, AppState>) {
    *state.remote.lock().unwrap() = None;
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct EmptyTrashResult {
    deleted: usize,
    /// Human-readable failures ("path: error").
    failed: Vec<String>,
    /// Tree nodes that were removed (the UI climbs out of them).
    deleted_ids: Vec<NodeId>,
}

#[tauri::command]
fn list_staged(state: State<'_, AppState>) -> Vec<staging::StagedItem> {
    state.staging.lock().unwrap().items().to_vec()
}

/// Stage a node of the open scan in the Trash.
#[tauri::command]
fn stage_node(
    node_id: NodeId,
    name: String,
    size: u64,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if node_id == FileTree::ROOT {
        return Err("The scan root can't be moved to the Trash".into());
    }
    let path = resolve_path(&state, node_id)?;
    let added = state.staging.lock().unwrap().add(staging::StagedItem {
        path: path.to_string_lossy().to_string(),
        name,
        size,
        node_id: Some(node_id),
        reason: None,
    });
    emit_staging(&app, &state);
    added
}

#[tauri::command]
fn unstage_path(path: String, app: AppHandle, state: State<'_, AppState>) {
    state.staging.lock().unwrap().remove(&path);
    emit_staging(&app, &state);
}

/// Permanently delete everything staged in the Trash — parallel across
/// items and inside each directory tree — then detach the items from the
/// in-memory tree. Items that fail stay staged.
#[tauri::command]
async fn empty_trash(app: AppHandle, state: State<'_, AppState>) -> Result<EmptyTrashResult, String> {
    let items = state.staging.lock().unwrap().items().to_vec();
    if items.is_empty() {
        return Ok(EmptyTrashResult::default());
    }

    // Remote session: the agent deletes on its own host and updates its tree.
    let ids: Vec<NodeId> = items.iter().filter_map(|i| i.node_id).collect();
    if let Some(result) = remote_call(&state, serde_json::json!({"cmd":"delete","nodeIds":ids})) {
        let v = result?;
        let failed: Vec<String> = v["failed"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| e.as_str().unwrap_or("unknown error").to_string())
                    .collect()
            })
            .unwrap_or_default();
        let did_fail =
            |i: &staging::StagedItem| failed.iter().any(|f| f.starts_with(&format!("{}: ", i.path)));
        let deleted_ids = items
            .iter()
            .filter(|i| !did_fail(i))
            .filter_map(|i| i.node_id)
            .collect();
        state.staging.lock().unwrap().retain(|i| did_fail(i));
        emit_staging(&app, &state);
        return Ok(EmptyTrashResult {
            deleted: v["deleted"].as_u64().unwrap_or(0) as usize,
            failed,
            deleted_ids,
        });
    }
    if state.tree.lock().unwrap().is_none() && !ids.is_empty() {
        return Err("Scan still in progress".into());
    }

    let paths: Vec<PathBuf> = items.iter().map(|i| PathBuf::from(&i.path)).collect();
    let results = tauri::async_runtime::spawn_blocking(move || {
        disk_scanner::parallel_delete_many(&paths)
    })
    .await
    .map_err(|e| e.to_string())?;

    let mut out = EmptyTrashResult::default();
    let mut failed_paths = std::collections::HashSet::new();
    {
        let mut guard = state.tree.lock().unwrap();
        for (item, result) in items.iter().zip(results) {
            match result {
                Ok(()) => {
                    out.deleted += 1;
                    if let Some(tree) = guard.as_mut() {
                        // Agent-staged paths may be in the tree without an id.
                        let id = item
                            .node_id
                            .or_else(|| tree.node_by_path(Path::new(&item.path)));
                        if let Some(id) = id.filter(|&id| id != FileTree::ROOT) {
                            tree.detach(id);
                            out.deleted_ids.push(id);
                        }
                    }
                }
                Err(e) => {
                    out.failed.push(format!("{}: {e}", item.path));
                    failed_paths.insert(item.path.clone());
                }
            }
        }
        if let Some(tree) = guard.as_mut() {
            if out.deleted > 0 {
                if let Some(clones) = state.clones.lock().unwrap().as_mut() {
                    clones.prune_unreachable(tree);
                }
            }
        }
    }
    state
        .staging
        .lock()
        .unwrap()
        .retain(|i| failed_paths.contains(&i.path));
    emit_staging(&app, &state);
    Ok(out)
}

#[tauri::command]
fn assistant_providers() -> Vec<assistant::ProviderInfo> {
    assistant::providers()
}

/// Send a chat message; returns the conversation's session id.
#[tauri::command]
async fn assistant_send(
    provider: assistant::Provider,
    text: String,
    context: Option<assistant::UiContext>,
    app: AppHandle,
) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || assistant::send(&app, provider, text, context))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn assistant_stop(app: AppHandle) {
    assistant::stop(&app);
}

#[tauri::command]
fn assistant_reset(app: AppHandle) {
    assistant::reset(&app);
}

/// Clone-aware reclaimable size of a node's subtree: bytes actually freed
/// if it were deleted (APFS clone-shared blocks excluded). Runs a targeted
/// walk; a new request cancels any walk still in flight.
#[tauri::command]
async fn unique_size(node_id: NodeId, state: State<'_, AppState>) -> Result<u64, String> {
    ensure_local(&state, "Reclaimable size")?;
    let path = {
        let guard = state.tree.lock().unwrap();
        let tree = guard.as_ref().ok_or("No scan loaded")?;
        if (node_id as usize) >= tree.len() {
            return Err("Unknown node".into());
        }
        tree.path_of(node_id)
    };
    let handle = ScanHandle::new();
    {
        let mut cur = state.unique_handle.lock().unwrap();
        if let Some(prev) = cur.take() {
            prev.cancel();
        }
        *cur = Some(handle.clone());
    }
    tauri::async_runtime::spawn_blocking(move || {
        disk_scanner::unique_size(&path, &handle).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn cancel_unique_size(state: State<'_, AppState>) {
    if let Some(handle) = state.unique_handle.lock().unwrap().take() {
        handle.cancel();
    }
}

#[tauri::command]
fn reveal_in_finder(node_id: NodeId, state: State<'_, AppState>) -> Result<(), String> {
    ensure_local(&state, "Show in Finder")?;
    let path = {
        let guard = state.tree.lock().unwrap();
        let tree = guard.as_ref().ok_or("No scan loaded")?;
        tree.path_of(node_id)
    };
    Command::new("open")
        .arg("-R")
        .arg(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn open_in_terminal(node_id: NodeId, state: State<'_, AppState>) -> Result<(), String> {
    ensure_local(&state, "Open in Terminal")?;
    let path = {
        let guard = state.tree.lock().unwrap();
        let tree = guard.as_ref().ok_or("No scan loaded")?;
        let p = tree.path_of(node_id);
        if tree.is_dir(node_id) {
            p
        } else {
            p.parent().map(Path::to_path_buf).unwrap_or(p)
        }
    };
    Command::new("open")
        .arg("-a")
        .arg("Terminal")
        .arg(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(AppState::default())
        .menu(|app| {
            use tauri::menu::{MenuBuilder, MenuItemBuilder, SubmenuBuilder};
            let settings_item = MenuItemBuilder::with_id("settings", "Settings…")
                .accelerator("CmdOrCtrl+,")
                .build(app)?;
            let updates_item =
                MenuItemBuilder::with_id("check-updates", "Check for Updates…").build(app)?;
            let app_menu = SubmenuBuilder::new(app, "Tidy Disk")
                .about(None)
                .item(&updates_item)
                .separator()
                .item(&settings_item)
                .separator()
                .services()
                .separator()
                .hide()
                .hide_others()
                .show_all()
                .separator()
                .quit()
                .build()?;
            let edit_menu = SubmenuBuilder::new(app, "Edit")
                .undo()
                .redo()
                .separator()
                .cut()
                .copy()
                .paste()
                .separator()
                .select_all()
                .build()?;
            let window_menu = SubmenuBuilder::new(app, "Window")
                .minimize()
                .separator()
                .close_window()
                .build()?;
            MenuBuilder::new(app)
                .items(&[&app_menu, &edit_menu, &window_menu])
                .build()
        })
        .on_menu_event(|app, event| {
            match event.id().as_ref() {
                "settings" => {
                    let _ = app.emit("menu:settings", ());
                }
                "check-updates" => {
                    let _ = app.emit("menu:check-updates", ());
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_volumes,
            volume_icon,
            load_settings,
            save_settings,
            start_scan,
            cancel_scan,
            set_watch,
            remote_scan,
            remote_disconnect,
            remote_volumes,
            set_host_password,
            has_host_password,
            ssh_dir,
            ssh_config_hosts,
            forget_scan,
            reveal_path,
            eject_volume,
            get_subtree,
            aggregate_items,
            search_view,
            node_path,
            copy_path,
            unique_size,
            cancel_unique_size,
            empty_trash,
            list_staged,
            stage_node,
            unstage_path,
            assistant_providers,
            assistant_send,
            assistant_stop,
            assistant_reset,
            reveal_in_finder,
            open_in_terminal,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
