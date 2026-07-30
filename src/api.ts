import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import type {
  ScanDone,
  ScanProgress,
  SearchResponse,
  SubtreeNode,
  SubtreeResponse,
  Volume,
} from "./types";

export const listVolumes = () => invoke<Volume[]>("list_volumes");

/** Finder icon for a path, as a PNG data URL. */
export const volumeIcon = (path: string) => invoke<string>("volume_icon", { path });

export const startScan = (path: string, capacityBytes?: number) =>
  invoke<void>("start_scan", { path, capacityBytes });

/** Deploy the bundled agent to `host` over SSH and scan `path` there. */
export const remoteScan = (host: string, path: string, keyPath?: string) =>
  invoke<void>("remote_scan", { host, path, keyPath });

/** Save (or clear, with null) a host's SSH password in the login Keychain. */
export const setHostPassword = (host: string, password: string | null) =>
  invoke<void>("set_host_password", { host, password });

export const hasHostPassword = (host: string) =>
  invoke<boolean>("has_host_password", { host });

/** Default directory for the key picker (~/.ssh). */
export const sshDir = () => invoke<string>("ssh_dir");

export const remoteDisconnect = () => invoke<void>("remote_disconnect");

/** Filesystems of a saved SSH host, shaped like local volumes. */
export const remoteVolumes = (host: string, keyPath?: string) =>
  invoke<Volume[]>("remote_volumes", { host, keyPath });

export const cancelScan = () => invoke<void>("cancel_scan");

export const forgetScan = () => invoke<void>("forget_scan");

/** Live-watch the scanned root (FSEvents) and patch the tree in place. */
export const setWatch = (enabled: boolean) => invoke<void>("set_watch", { enabled });

export const onTreeUpdated = (cb: () => void) => listen("tree:updated", cb);

export const onWatchLost = (cb: () => void) => listen("watch:lost", cb);

export const revealPath = (path: string) => invoke<void>("reveal_path", { path });

export const ejectVolume = (path: string) => invoke<void>("eject_volume", { path });

// Angular display floor: no item renders below 0.5% of the full circle,
// where the circle is the volume capacity when free space is shown
// (capacityBytes set) or the view total otherwise.
export const getSubtree = (
  nodeId: number,
  shrinkClones = false,
  capacityBytes?: number,
  depth = 15,
  minFraction = 0.005,
) =>
  invoke<SubtreeResponse>("get_subtree", {
    nodeId,
    depth,
    minFraction,
    capacityBytes,
    shrinkClones,
  });

/** Items folded into a "smaller objects" aggregate, size-descending. */
export const aggregateItems = (
  parentId: number,
  viewRootId: number,
  shrinkClones = false,
  capacityBytes?: number,
  minFraction = 0.005,
) =>
  invoke<SubtreeNode[]>("aggregate_items", {
    parentId,
    viewRootId,
    minFraction,
    capacityBytes,
    shrinkClones,
  });

export const searchView = (
  query: string,
  viewRootId: number,
  shrinkClones = false,
  capacityBytes?: number,
  minFraction = 0.005,
) =>
  invoke<SearchResponse>("search_view", {
    query,
    viewRootId,
    minFraction,
    capacityBytes,
    shrinkClones,
  });

export const nodePath = (nodeId: number) =>
  invoke<string>("node_path", { nodeId });

export const copyPath = (nodeId: number) =>
  invoke<void>("copy_path", { nodeId });

export interface EmptyTrashResult {
  deleted: number;
  failed: string[];
}

/** Permanently delete the staged items (parallel, in Rust). */
export const emptyTrash = (nodeIds: number[]) =>
  invoke<EmptyTrashResult>("empty_trash", { nodeIds });

/** Clone-aware bytes actually freed if this node were deleted. */
export const uniqueSize = (nodeId: number) =>
  invoke<number>("unique_size", { nodeId });

export const cancelUniqueSize = () => invoke<void>("cancel_unique_size");

export const revealInFinder = (nodeId: number) =>
  invoke<void>("reveal_in_finder", { nodeId });

export const openInTerminal = (nodeId: number) =>
  invoke<void>("open_in_terminal", { nodeId });

export const onScanProgress = (cb: (p: ScanProgress) => void) =>
  listen<ScanProgress>("scan:progress", (e) => cb(e.payload));

export const onScanDone = (cb: (d: ScanDone) => void) =>
  listen<ScanDone>("scan:done", (e) => cb(e.payload));

export const onScanError = (cb: (msg: string) => void) =>
  listen<string>("scan:error", (e) => cb(e.payload));

export type { UnlistenFn };
