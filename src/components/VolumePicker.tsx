import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useState } from "react";
import {
  ejectVolume,
  listVolumes,
  remoteVolumes,
  revealPath,
  setHostPassword,
  volumeIcon,
} from "../api";
import { formatBytes } from "../format";
import type { RemoteHost } from "../settings";
import type { Volume } from "../types";
import { HostForm } from "./HostForm";

/** Solid usage color: green → yellow → orange → red as the disk fills. */
function usageColor(pct: number): string {
  const hue = Math.max(0, 120 - (pct / 100) * 120);
  return `hsl(${hue.toFixed(0)} 72% 48%)`;
}

/** One volume row — identical UI for local volumes and remote mounts. */
function VolumeCard({
  volume,
  icon,
  scanned,
  menuOpen,
  onToggleMenu,
  onScan,
  onView,
  onForget,
  onReveal,
  onEject,
}: {
  volume: Volume;
  icon?: string;
  scanned: boolean;
  menuOpen: boolean;
  onToggleMenu: (open: boolean) => void;
  onScan: () => void;
  onView: () => void;
  onForget: () => void;
  /** Local-only actions; omitted for remote mounts. */
  onReveal?: () => void;
  onEject?: () => void;
}) {
  const v = volume;
  const used = v.totalBytes - v.freeBytes;
  const pct = v.totalBytes > 0 ? (used / v.totalBytes) * 100 : 0;
  return (
    <div
      className="volume-card"
      role="button"
      onClick={() => (scanned ? onView() : onScan())}
      onMouseLeave={() => onToggleMenu(false)}
    >
      <div className="volume-icon">
        {icon ? (
          <img src={icon} alt="" className="volume-icon-img" />
        ) : (
          <svg viewBox="0 0 24 24" width="30" height="30" className="volume-icon-generic">
            <rect x="3" y="5" width="18" height="6" rx="1.5" fill="none" stroke="currentColor" strokeWidth="1.6" />
            <rect x="3" y="13" width="18" height="6" rx="1.5" fill="none" stroke="currentColor" strokeWidth="1.6" />
            <circle cx="6.5" cy="8" r="1" fill="currentColor" />
            <circle cx="6.5" cy="16" r="1" fill="currentColor" />
          </svg>
        )}
      </div>
      <div className="volume-info">
        <div className="volume-name">{v.name}</div>
        {v.totalBytes > 0 && (
          <>
            <div className="volume-bar">
              <div
                className="volume-bar-fill"
                style={{ width: `${pct}%`, background: usageColor(pct) }}
              />
            </div>
            <div className="volume-detail">
              {formatBytes(v.freeBytes)} free of {formatBytes(v.totalBytes)}
            </div>
          </>
        )}
      </div>
      <div className="volume-action split" onClick={(e) => e.stopPropagation()}>
        <span className="split-main" onClick={() => (scanned ? onView() : onScan())}>
          {scanned ? "View" : "Scan"}
        </span>
        {(scanned || onReveal || onEject) && (
          <span className="split-caret" onClick={() => onToggleMenu(!menuOpen)}>
            ▾
          </span>
        )}
        {menuOpen && (
          <div className="context-menu volume-menu">
            {scanned && (
              <>
                <button
                  className="menu-item"
                  onClick={() => {
                    onToggleMenu(false);
                    onScan();
                  }}
                >
                  Rescan
                </button>
                <button
                  className="menu-item"
                  onClick={() => {
                    onToggleMenu(false);
                    onForget();
                  }}
                >
                  Forget Scan Result
                </button>
                {(onReveal || onEject) && <div className="menu-sep" />}
              </>
            )}
            {onReveal && (
              <button
                className="menu-item"
                onClick={() => {
                  onToggleMenu(false);
                  onReveal();
                }}
              >
                Show in Finder
              </button>
            )}
            {onEject && (
              <>
                <div className="menu-sep" />
                <button
                  className="menu-item"
                  onClick={() => {
                    onToggleMenu(false);
                    onEject();
                  }}
                >
                  Eject “{v.name}”
                </button>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

export function VolumePicker({
  onPick,
  onRemotePick,
  remoteHosts,
  onAddHost,
  onRemoveHost,
  scannedPath,
  scannedHost,
  onView,
  onForget,
}: {
  onPick: (path: string, name: string, capacityBytes?: number) => void;
  /** Scan a remote host's entire disk. */
  onRemotePick: (
    host: RemoteHost,
    name: string,
    capacityBytes?: number,
    freeBytes?: number,
  ) => void;
  remoteHosts: RemoteHost[];
  onAddHost: (host: RemoteHost) => void;
  onRemoveHost: (host: string) => void;
  /** Identity of the kept scan result, if any. */
  scannedPath?: string | null;
  scannedHost?: string | null;
  onView: () => void;
  onForget: () => void;
}) {
  const [volumes, setVolumes] = useState<Volume[]>([]);
  const [icons, setIcons] = useState<Record<string, string>>({});
  const [remote, setRemote] = useState<Record<string, Volume[] | "loading" | { error: string }>>({});
  const [menuFor, setMenuFor] = useState<string | null>(null);
  /** null = closed, "new" = add form, otherwise the host being edited. */
  const [hostForm, setHostForm] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const loadVolumes = useCallback(() => {
    listVolumes()
      .then((vols) => {
        setVolumes(vols);
        for (const v of vols) {
          volumeIcon(v.path)
            .then((icon) => setIcons((cur) => ({ ...cur, [v.path]: icon })))
            .catch(() => {});
        }
      })
      .catch((e) => setError(String(e)));
  }, []);

  useEffect(loadVolumes, [loadVolumes]);

  // Fetch each saved host's filesystems in the background.
  useEffect(() => {
    for (const h of remoteHosts) {
      setRemote((cur) => (cur[h.host] ? cur : { ...cur, [h.host]: "loading" }));
      if (remote[h.host] === undefined) {
        remoteVolumes(h.host, h.keyPath)
          .then((vols) => setRemote((cur) => ({ ...cur, [h.host]: vols })))
          .catch((e) => setRemote((cur) => ({ ...cur, [h.host]: { error: String(e) } })));
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [remoteHosts]);

  const removeHost = useCallback(
    (host: string) => {
      setHostForm((cur) => (cur === host ? null : cur));
      setRemote((cur) => {
        const next = { ...cur };
        delete next[host];
        return next;
      });
      // Don't leave the password behind in the Keychain.
      void setHostPassword(host, null).catch(() => {});
      onRemoveHost(host);
    },
    [onRemoveHost],
  );

  const eject = useCallback(
    (v: Volume) => {
      ejectVolume(v.path)
        .then(loadVolumes)
        .catch((e) => setError(String(e)));
    },
    [loadVolumes],
  );

  const chooseFolder = async () => {
    const dir = await open({ directory: true, multiple: false, title: "Choose a folder to scan" });
    if (typeof dir === "string") {
      onPick(dir, dir.split("/").filter(Boolean).pop() ?? dir);
    }
  };

  return (
    <div className="picker">
      <h1>Disks and Folders</h1>
      {error && (
        <div className="error-banner" onClick={() => setError(null)}>
          {error}
        </div>
      )}
      <div className="volume-list">
        {volumes.map((v) => (
          <VolumeCard
            key={v.path}
            volume={v}
            icon={icons[v.path]}
            scanned={!scannedHost && scannedPath === v.path}
            menuOpen={menuFor === v.path}
            onToggleMenu={(open) => setMenuFor(open ? v.path : null)}
            onScan={() => onPick(v.path, v.name, v.totalBytes)}
            onView={onView}
            onForget={onForget}
            onReveal={() => void revealPath(v.path)}
            onEject={v.path.startsWith("/Volumes/") ? () => eject(v) : undefined}
          />
        ))}
      </div>

      {remoteHosts.map((rh) => {
        const host = rh.host;
        const entry = remote[host];
        return (
          <div key={host} className="remote-host">
            <div className="remote-host-header">
              <span className="remote-host-name">{host}</span>
              {rh.keyPath && (
                <span className="remote-host-key" title={rh.keyPath}>
                  {rh.keyPath.split("/").pop()}
                </span>
              )}
              <button
                className="remote-host-btn"
                title="Edit host, key and password"
                onClick={() => setHostForm(hostForm === host ? null : host)}
              >
                Edit
              </button>
              <button
                className="remote-host-btn danger"
                title="Remove this host"
                onClick={() => removeHost(host)}
              >
                Remove
              </button>
            </div>
            {hostForm === host && (
              <HostForm
                initial={rh}
                existing={remoteHosts.map((h) => h.host)}
                onSave={(h) => {
                  setHostForm(null);
                  setRemote((cur) => {
                    const next = { ...cur };
                    delete next[host];
                    if (h.host !== host) delete next[h.host];
                    return next;
                  });
                  if (h.host !== host) onRemoveHost(host);
                  onAddHost(h);
                }}
                onRemove={() => removeHost(host)}
                onCancel={() => setHostForm(null)}
              />
            )}
            {entry === "loading" || entry === undefined ? (
              <div className="remote-host-status">Connecting…</div>
            ) : Array.isArray(entry) ? (
              <div className="volume-list">
                {entry.map((v) => {
                  const key = `${host}:${v.path}`;
                  return (
                    <VolumeCard
                      key={key}
                      volume={v}
                      scanned={scannedHost === host && scannedPath === v.path}
                      menuOpen={menuFor === key}
                      onToggleMenu={(open) => setMenuFor(open ? key : null)}
                      onScan={() =>
                        onRemotePick(
                          rh,
                          host,
                          v.totalBytes > 0 ? v.totalBytes : undefined,
                          v.totalBytes > 0 ? v.freeBytes : undefined,
                        )
                      }
                      onView={onView}
                      onForget={onForget}
                    />
                  );
                })}
              </div>
            ) : (
              <div className="remote-host-status error">{entry.error}</div>
            )}
          </div>
        );
      })}

      <div className="picker-actions">
        <button className="choose-folder" onClick={chooseFolder}>
          Scan a Folder…
        </button>
        <button className="choose-folder secondary" onClick={() => setHostForm("new")}>
          Add Remote Host…
        </button>
      </div>
      {hostForm === "new" && (
        <HostForm
          existing={remoteHosts.map((h) => h.host)}
          onSave={(h) => {
            setHostForm(null);
            onAddHost(h);
          }}
          onCancel={() => setHostForm(null)}
        />
      )}
      <p className="picker-hint">
        Tip: grant Full Disk Access in System Settings → Privacy &amp; Security for a complete scan.
      </p>
    </div>
  );
}
