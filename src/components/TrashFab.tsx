import { useEffect, useRef, useState } from "react";
import { formatBytes } from "../format";
import type { StagedItem } from "../types";

/** In-app trash: staged items awaiting permanent deletion. Sits above the
 *  search control; also the drop target for drag-to-trash. */
export function TrashFab({
  items,
  busy,
  canEmpty,
  remote,
  dragging,
  onRestore,
  onEmpty,
}: {
  items: StagedItem[];
  busy: boolean;
  canEmpty: boolean;
  /** Remote session: name the host in the confirmation. */
  remote?: string | null;
  /** A drag is in flight; `deletable` says whether a drop would stage. */
  dragging?: { deletable: boolean } | null;
  onRestore: (path: string) => void;
  onEmpty: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const total = items.reduce((s, i) => s + i.size, 0);

  // Clicking anywhere outside closes the panel.
  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
        setConfirming(false);
      }
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [open]);

  const rejecting = dragging ? !dragging.deletable : false;

  return (
    <div className="trash-fab-wrap" ref={wrapRef}>
      {open && (
        <div className="trash-panel">
          <div className="sidebar-header">
            <span className="sidebar-title muted-title">Trash</span>
            {items.length > 0 && <span className="sidebar-total">{formatBytes(total)}</span>}
          </div>
          {items.length === 0 ? (
            <div className="sidebar-loading">Empty</div>
          ) : (
            <ul className="sidebar-list trash-list">
              {items.map((i) => (
                <li
                  key={i.path}
                  className={"sidebar-row" + (i.reason ? " trash-row-reason" : "")}
                  title={i.path}
                >
                  <span className="dot" style={{ background: i.reason ? "#a78bfa" : "#6b717c" }} />
                  <span className="row-name">
                    {i.name}
                    {i.reason && <span className="trash-reason">{i.reason}</span>}
                  </span>
                  <span className="row-size">{formatBytes(i.size)}</span>
                  <button
                    className="trash-restore"
                    title="Remove from Trash"
                    onClick={() => onRestore(i.path)}
                  >
                    ✕
                  </button>
                </li>
              ))}
            </ul>
          )}
          {items.length > 0 && !confirming && (
            <button
              className="trash-empty"
              disabled={busy || !canEmpty}
              title={canEmpty ? undefined : "Available once the scan completes"}
              onClick={() => setConfirming(true)}
            >
              Empty Trash…
            </button>
          )}
          {confirming && (
            <div className="trash-confirm">
              <span>
                Permanently delete {items.length} item{items.length > 1 ? "s" : ""} (
                {formatBytes(total)}){remote ? ` on ${remote}` : ""}? This cannot be undone
                {remote ? " — there is no Trash on the remote host" : ""}.
              </span>
              <div className="trash-confirm-actions">
                <button onClick={() => setConfirming(false)} disabled={busy}>
                  Cancel
                </button>
                <button
                  className="danger"
                  disabled={busy}
                  onClick={() => {
                    setConfirming(false);
                    onEmpty();
                  }}
                >
                  {busy ? "Deleting…" : "Delete"}
                </button>
              </div>
            </div>
          )}
        </div>
      )}
      <button
        className={
          "trash-fab" +
          (items.length > 0 ? " has-items" : "") +
          (dragging ? (rejecting ? " drag-no" : " drag-ok") : "")
        }
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onClick={() => setOpen(!open)}
      >
        {rejecting ? (
          <span className="trash-reject">✕</span>
        ) : (
          <svg viewBox="0 0 24 24" width="18" height="18">
            <path
              d="M4 7h16M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2m-9 0 1 13a1 1 0 0 0 1 .9h8a1 1 0 0 0 1-.9L19 7M10 11v6m4-6v6"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
            />
          </svg>
        )}
        {!dragging && hovered ? (
          <span className="trash-size">Show Trash</span>
        ) : !dragging && items.length > 0 ? (
          <span className="trash-size">{formatBytes(total)}</span>
        ) : null}
        {!dragging && items.length > 0 && <span className="trash-badge">{items.length}</span>}
      </button>
    </div>
  );
}
