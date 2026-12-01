import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  forgetScan,
  onScanDone,
  onScanError,
  onScanProgress,
  remoteScan,
  startScan,
} from "./api";
import { useAssistant } from "./assistant";
import { Explorer } from "./components/Explorer";
import { SettingsModal } from "./components/SettingsModal";
import { VolumePicker } from "./components/VolumePicker";
import {
  defaultSettings,
  loadSettingsFile,
  RemoteHost,
  saveSettings,
  Settings,
} from "./settings";
import type { ScanDone, ScanProgress } from "./types";
import { checkForUpdates } from "./updater";

type Screen =
  | { kind: "picker" }
  | {
      kind: "explore";
      name: string;
      capacityBytes?: number;
      /** Known free space (remote scans: from df, since the agent can't report it). */
      freeBytes?: number;
      scan: ScanDone | null;
      /** SSH host when viewing a remote scan. */
      host?: string;
    };

interface KeptScan {
  path: string;
  name: string;
  capacityBytes?: number;
  host?: string;
  scan: ScanDone;
}

export default function App() {
  const [screen, setScreen] = useState<Screen>({ kind: "picker" });
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [lastScan, setLastScan] = useState<KeptScan | null>(null);
  const [scanError, setScanError] = useState<string | null>(null);
  const [settings, setSettings] = useState<Settings>(defaultSettings);
  const [showSettings, setShowSettings] = useState(false);
  /** Set once the user edits hosts, so the async file load can't undo it. */
  const hostsEdited = useRef(false);

  // The persisted settings file is the source of truth — but merge host
  // lists so nothing added before the async load resolves gets dropped.
  useEffect(() => {
    loadSettingsFile().then(
      (s) =>
        s &&
        setSettings((cur) => ({
          ...s,
          // The user's in-session host edits are authoritative.
          remoteHosts: hostsEdited.current ? cur.remoteHosts : s.remoteHosts,
        })),
    );
  }, []);
  const screenRef = useRef(screen);
  screenRef.current = screen;

  const changeSettings = useCallback((patch: Partial<Settings>) => {
    if (patch.remoteHosts) hostsEdited.current = true;
    setSettings((cur) => {
      const next = { ...cur, ...patch };
      saveSettings(next);
      return next;
    });
  }, []);

  const assistant = useAssistant(settings.assistantProvider, (p) =>
    changeSettings({ assistantProvider: p }),
  );

  // Cmd+, and the app menu's Settings… item open the settings.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.key === ",") {
        e.preventDefault();
        setShowSettings(true);
      }
    };
    window.addEventListener("keydown", onKey);
    const unlisten = listen("menu:settings", () => setShowSettings(true));
    return () => {
      window.removeEventListener("keydown", onKey);
      unlisten.then((un) => un());
    };
  }, []);

  useEffect(() => {
    if (!import.meta.env.DEV) checkForUpdates({ manual: false });
    const unlisten = listen("menu:check-updates", () => checkForUpdates({ manual: true }));
    return () => {
      unlisten.then((un) => un());
    };
  }, []);

  useEffect(() => {
    const subs = [
      onScanProgress(setProgress),
      onScanDone((done) => {
        const cur = screenRef.current;
        // Remote agents can't report free space; fill in the df figure.
        const patched =
          cur.kind === "explore" && done.freeBytes == null && cur.freeBytes != null
            ? { ...done, freeBytes: cur.freeBytes }
            : done;
        if (cur.kind === "explore") {
          setLastScan({
            path: patched.rootPath,
            name: cur.name,
            capacityBytes: cur.capacityBytes,
            host: cur.host,
            scan: patched,
          });
        }
        setScreen((s) => (s.kind === "explore" ? { ...s, scan: patched } : s));
      }),
      onScanError((msg) => {
        setScanError(msg);
        setScreen({ kind: "picker" });
      }),
    ];
    return () => {
      subs.forEach((s) => s.then((un) => un()));
    };
  }, []);

  const pick = useCallback((path: string, name: string, capacityBytes?: number) => {
    setScanError(null);
    setProgress(null);
    setLastScan(null); // a new scan replaces the kept result
    startScan(path, capacityBytes)
      .then(() => setScreen({ kind: "explore", name, capacityBytes, scan: null }))
      .catch((e) => setScanError(String(e)));
  }, []);

  const pickRemote = useCallback(
    (h: RemoteHost, name: string, capacityBytes?: number, freeBytes?: number) => {
      setScanError(null);
      setProgress(null);
      setLastScan(null);
      // Switch screens immediately (connect + deploy can take seconds);
      // the explorer shows "Starting scan…" until data arrives.
      setScreen({
        kind: "explore",
        name,
        capacityBytes,
        freeBytes,
        scan: null,
        host: h.host,
      });
      // Remote scans always cover the entire disk.
      remoteScan(h.host, "/", h.keyPath).catch((e) => {
        setScanError(String(e));
        setScreen({ kind: "picker" });
      });
    },
    [],
  );

  const viewLast = useCallback(() => {
    if (!lastScan) return;
    setScreen({
      kind: "explore",
      name: lastScan.name,
      capacityBytes: lastScan.capacityBytes,
      host: lastScan.host,
      scan: lastScan.scan,
    });
  }, [lastScan]);

  const forgetLast = useCallback(() => {
    setLastScan(null);
    void forgetScan();
  }, []);

  return (
    <div className="app" onContextMenu={(e) => e.preventDefault()}>
      {screen.kind === "picker" && (
        <div className="picker-screen" data-tauri-drag-region>
          {scanError && <div className="error-banner">{scanError}</div>}
          <VolumePicker
            onPick={pick}
            onRemotePick={pickRemote}
            remoteHosts={settings.remoteHosts}
            onAddHost={(h) =>
              changeSettings({
                remoteHosts: [...settings.remoteHosts.filter((x) => x.host !== h.host), h],
              })
            }
            onRemoveHost={(host) =>
              changeSettings({
                remoteHosts: settings.remoteHosts.filter((x) => x.host !== host),
              })
            }
            scannedPath={lastScan?.path ?? null}
            scannedHost={lastScan?.host ?? null}
            onView={viewLast}
            onForget={forgetLast}
          />
        </div>
      )}
      {screen.kind === "explore" && (
        <Explorer
          scan={screen.scan}
          progress={progress}
          volumeName={screen.name}
          capacityBytes={screen.capacityBytes}
          remote={screen.host !== undefined}
          settings={settings}
          onSettingsChange={changeSettings}
          assistant={assistant}
          onBackToDisks={() => setScreen({ kind: "picker" })}
        />
      )}
      {showSettings && (
        <SettingsModal
          settings={settings}
          onChange={changeSettings}
          onClose={() => setShowSettings(false)}
        />
      )}
    </div>
  );
}
