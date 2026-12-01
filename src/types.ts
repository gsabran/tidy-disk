export interface Volume {
  name: string;
  path: string;
  totalBytes: number;
  freeBytes: number;
  removable: boolean;
}

export interface ScanProgress {
  files: number;
  dirs: number;
  bytes: number;
  errors: number;
}

export interface ScanDone {
  rootPath: string;
  totalSize: number;
  nodeCount: number;
  errorCount: number;
  /** Full size of the scanned volume, when known (chart's full circle). */
  capacityBytes?: number | null;
  freeBytes: number | null;
  /** APFS clone groups detected post-scan. */
  cloneGroups: number;
  /** Bytes counted more than once because of clone copies. */
  cloneDuplicatedBytes: number;
}

export interface SubtreeNode {
  id: number;
  name: string;
  size: number;
  isDir: boolean;
  /** Stand-in entry for many small siblings folded together. */
  aggregated: boolean;
  childCount: number;
  /** Redundant clone copy: path of the group's primary. */
  cloneOf?: string;
  /** Clone group primary: total number of identical copies. */
  cloneCount?: number;
  children: SubtreeNode[];
}

export interface Crumb {
  id: number;
  name: string;
}

export interface SearchMatch {
  id: number;
  name: string;
  size: number;
  isDir: boolean;
  path: string;
}

export interface SearchAggregate {
  parentId: number;
  matchedMembers: number;
  items: SearchMatch[];
}

export interface SearchResponse {
  /** Total matching entries in the whole tree. */
  total: number;
  matches: SearchMatch[];
  /** Rendered arcs that are themselves matches (parents excluded). */
  lit: number[];
  /** "Smaller items" aggregates of the view that contain matches. */
  aggregates: SearchAggregate[];
}

export interface SubtreeResponse {
  node: SubtreeNode;
  path: string;
  ancestors: Crumb[];
}

/** An item staged in the in-app Trash (deleted when the Trash is emptied). */
export interface StagedItem {
  path: string;
  name: string;
  size: number;
  /** Node in the open scan, when the item is part of it. */
  nodeId: number | null;
  /** Why the assistant staged it (null when staged by hand). */
  reason: string | null;
}

export type AssistantProvider = "claude" | "codex";

export interface ContextItem {
  /** Full path (for folded entries: the folder they live in). */
  path: string;
  size: number;
  isDir: boolean;
  /** Folded "smaller items" entry: how many items it stands for. */
  aggregatedCount?: number;
}

/** What the user sees when sending a chat message; the backend adds the
 *  open scan and the Trash. */
export interface AssistantContext {
  viewPath: string;
  viewSize: number;
  visible: ContextItem[];
  search: { query: string; total: number } | null;
  focused: ContextItem | null;
  scanning: boolean;
}

export interface ProviderInfo {
  id: AssistantProvider;
  label: string;
  /** Resolved binary, or null when not installed. */
  path: string | null;
}

/** Streamed from the local agent; `session` identifies the conversation. */
export type AssistantEvent = { session: number } & (
  | { kind: "text"; text: string }
  | { kind: "tool"; name: string; detail: string }
  | { kind: "error"; message: string }
  | { kind: "idle" }
);
