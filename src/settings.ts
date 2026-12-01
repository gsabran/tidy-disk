import { invoke } from "@tauri-apps/api/core";
import type { ChartMode } from "./sunburst/Sunburst";
import type { Theme } from "./sunburst/layout";
import type { AssistantProvider } from "./types";

export type CloneDisplay = "normal" | "translucent" | "shrink";

export interface Settings {
  chartMode: ChartMode;
  /** How redundant APFS clone copies are rendered. */
  cloneDisplay: CloneDisplay;
  theme: Theme;
  /** Keep the chart in sync with live filesystem changes (FSEvents). */
  watch: boolean;
  /** Saved SSH hosts shown in the picker. Passwords are NOT stored here —
   *  they live in the login Keychain, keyed by host. */
  remoteHosts: RemoteHost[];
  /** Local agent used by the assistant chat (first installed by default). */
  assistantProvider?: AssistantProvider;
}

export interface RemoteHost {
  /** "user@host" as passed to ssh. */
  host: string;
  /** Identity file (`ssh -i`), when one was selected. */
  keyPath?: string;
}

/** Accepts the legacy `string[]` shape and the current object shape. */
export function normalizeHosts(raw: unknown): RemoteHost[] {
  if (!Array.isArray(raw)) return [];
  return raw
    .map((h) => (typeof h === "string" ? { host: h } : (h as RemoteHost)))
    .filter((h) => h && typeof h.host === "string" && h.host !== "");
}

/** Synchronous defaults for first render (migrates pre-file localStorage
 *  keys); the persisted file, if any, is applied right after. */
export function defaultSettings(): Settings {
  return {
    chartMode: localStorage.getItem("chartMode") === "line" ? "line" : "circle",
    cloneDisplay: localStorage.getItem("shrinkClones") === "1" ? "shrink" : "translucent",
    theme: "vibrant",
    watch: false,
    remoteHosts: normalizeHosts(JSON.parse(localStorage.getItem("remoteHosts") ?? "[]")),
  };
}

/** Settings from Application Support/<bundle id>/settings.json. */
export async function loadSettingsFile(): Promise<Settings | null> {
  try {
    const raw = await invoke<string | null>("load_settings");
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    return {
      ...defaultSettings(),
      ...parsed,
      remoteHosts: normalizeHosts(parsed.remoteHosts),
    };
  } catch {
    return null;
  }
}

export function saveSettings(s: Settings) {
  // localStorage mirror keeps hosts if the settings file is unavailable.
  localStorage.setItem("remoteHosts", JSON.stringify(s.remoteHosts));
  void invoke("save_settings", { json: JSON.stringify(s, null, 2) }).catch(() => {});
}
