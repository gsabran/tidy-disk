import { useCallback, useEffect, useRef, useState } from "react";
import {
  aggregateItems,
  cancelScan,
  copyPath,
  emptyTrash,
  getSubtree,
  onTreeUpdated,
  onWatchLost,
  openInTerminal,
  revealInFinder,
  searchView,
  setWatch,
} from "../api";
import { formatBytes, formatCount } from "../format";
import { Sunburst } from "../sunburst/Sunburst";
import type { Settings } from "../settings";
import type {
  Crumb,
  ScanDone,
  ScanProgress,
  SearchAggregate,
  SearchMatch,
  SubtreeNode,
  SubtreeResponse,
} from "../types";
import { ContextMenu, MenuState } from "./ContextMenu";
import { SearchFab } from "./SearchFab";
import { Sidebar } from "./Sidebar";
import { TrashFab, TrashItem } from "./TrashFab";

interface Tooltip {
  name: string;
  size: number;
  cloneOf?: string;
  cloneCount?: number;
  trashed?: boolean;
  x: number;
  y: number;
}

const SCAN_POLL_MS = 700;

/**
 * The main screen, used both during a scan (scan === null: the view polls
 * the live partial tree, sizes grow in place) and after completion.
 */
export function Explorer({
  scan,
  progress,
  volumeName,
  capacityBytes,
  remote = false,
  settings,
  onSettingsChange,
  onBackToDisks,
}: {
  scan: ScanDone | null;
  progress?: ScanProgress | null;
  volumeName: string;
  capacityBytes?: number;
  /** Viewing a remote (SSH) scan: local-only actions are hidden. */
  remote?: boolean;
  settings: Settings;
  onSettingsChange: (patch: Partial<Settings>) => void;
  onBackToDisks: () => void;
}) {
  const scanning = scan === null;
  // The finished scan's own capacity figure is authoritative (remote scans
  // measure it agent-side); the prop covers the in-progress phase.
  const effectiveCapacity = scan?.capacityBytes ?? capacityBytes;
  const [view, setView] = useState<SubtreeResponse | null>(null);
  const [tooltip, setTooltip] = useState<Tooltip | null>(null);
  const [hoveredId, setHoveredId] = useState<number | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [trashed, setTrashed] = useState<Map<number, TrashItem>>(new Map());
  const [trashBusy, setTrashBusy] = useState(false);
  const shrinkClones = settings.cloneDisplay === "shrink";
  const [aggregate, setAggregate] = useState<{
    parentId: number;
    name: string;
    size: number;
    items: SubtreeNode[] | null;
  } | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchResults, setSearchResults] = useState<{
    total: number;
    matches: SearchMatch[];
    lit: Set<number>;
    aggregates: Map<number, SearchAggregate>;
  } | null>(null);
  const [focus, setFocus] = useState<{ id: number; aggregated: boolean } | null>(null);
  const [drag, setDrag] = useState<{ node: SubtreeNode; x: number; y: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const currentId = useRef(0);
  /** Views left by going up — consumed by Cmd+Down to descend again. */
  const downStack = useRef<number[]>([]);
  const shrinkRef = useRef(shrinkClones);
  shrinkRef.current = shrinkClones;
  const capacityRef = useRef(effectiveCapacity);
  capacityRef.current = effectiveCapacity;
  const scanningRef = useRef(scanning);
  scanningRef.current = scanning;
  const searchRef = useRef(searchQuery);
  searchRef.current = searchQuery;
  const trashedRef = useRef(trashed);
  trashedRef.current = trashed;
  const dragRef = useRef(drag);
  dragRef.current = drag;
  const dragPending = useRef<{ node: SubtreeNode; x: number; y: number } | null>(null);
  const dragHappened = useRef(false);

  const runSearch = useCallback(() => {
    const q = searchRef.current.trim();
    if (q === "") {
      setSearchResults(null);
      return;
    }
    searchView(
      q,
      currentId.current,
      shrinkRef.current,
      currentId.current === 0 ? capacityRef.current : undefined,
    )
      .then((r) =>
        setSearchResults({
          total: r.total,
          matches: r.matches,
          lit: new Set(r.lit),
          aggregates: new Map(r.aggregates.map((a) => [a.parentId, a])),
        }),
      )
      .catch(() => {
        // Live tree may be momentarily unavailable; keep last results.
      });
  }, []);

  const navigate = useCallback(
    (nodeId: number, opts?: { keepUi?: boolean; keepStack?: boolean }) => {
      if (!opts?.keepStack && nodeId !== currentId.current) {
        // Manually descending into the same child we came up from keeps
        // the deeper history; any other jump invalidates it.
        if (downStack.current[downStack.current.length - 1] === nodeId) {
          downStack.current.pop();
        } else {
          downStack.current = [];
        }
      }
      currentId.current = nodeId;
      // Capacity (free-space circle) only applies at the scan root view.
      getSubtree(nodeId, shrinkRef.current, nodeId === 0 ? capacityRef.current : undefined)
        .then((r) => {
          setView(r);
          if (!opts?.keepUi) {
            setHoveredId(null);
            setTooltip(null);
            setAggregate(null);
            setFocus(null);
          }
        })
        .catch((e) => {
          // During a scan the live tree may not be queryable yet.
          if (!scanningRef.current) setError(String(e));
        });
      if (searchRef.current.trim() !== "") runSearch();
    },
    [runSearch],
  );

  useEffect(() => navigate(0), [navigate]);

  // While scanning, poll the current view (and search) for live updates.
  useEffect(() => {
    if (!scanning) return;
    const t = setInterval(() => navigate(currentId.current, { keepUi: true }), SCAN_POLL_MS);
    return () => clearInterval(t);
  }, [scanning, navigate]);

  // On completion, refetch once for clone annotations and final sizes.
  useEffect(() => {
    if (!scanning) navigate(currentId.current, { keepUi: true });
  }, [scanning, navigate]);

  // Live watch: keep the tree in sync with filesystem changes.
  const [watchLost, setWatchLost] = useState(false);
  useEffect(() => {
    if (scanning || remote) return;
    setWatch(settings.watch).catch(() => {});
    return () => {
      setWatch(false).catch(() => {});
    };
  }, [scanning, remote, settings.watch]);

  useEffect(() => {
    const subs = [
      onTreeUpdated(() => navigate(currentId.current, { keepUi: true })),
      onWatchLost(() => setWatchLost(true)),
    ];
    return () => {
      subs.forEach((s) => s.then((un) => un()));
    };
  }, [navigate]);

  // Re-fetch the current view whenever the shrink setting flips.
  useEffect(() => {
    navigate(currentId.current, { keepStack: true });
  }, [shrinkClones, navigate]);

  // Debounced search on query change.
  useEffect(() => {
    if (searchQuery.trim() === "") {
      setSearchResults(null);
      return;
    }
    const t = setTimeout(runSearch, 250);
    return () => clearTimeout(t);
  }, [searchQuery, runSearch]);

  const goUp = useCallback(() => {
    if (!view || view.ancestors.length < 2) return;
    downStack.current.push(currentId.current);
    navigate(view.ancestors[view.ancestors.length - 2].id, { keepStack: true });
  }, [view, navigate]);

  const goDown = useCallback(() => {
    const id = downStack.current.pop();
    if (id !== undefined) navigate(id, { keepStack: true });
  }, [navigate]);

  // Cmd+Up: one level up. Cmd+Down: back down, if we went up before.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!e.metaKey || e.target instanceof HTMLInputElement) return;
      if (e.key === "ArrowUp") {
        e.preventDefault();
        goUp();
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        goDown();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [goUp, goDown]);

  const handleHover = useCallback(
    (node: SubtreeNode | null, x: number, y: number) => {
      if (node) {
        const aggHit =
          node.aggregated && searchResults ? searchResults.aggregates.get(node.id) : undefined;
        setTooltip({
          name: aggHit ? `${aggHit.matchedMembers} smaller items matched` : node.name,
          size: node.size,
          cloneOf: node.cloneOf,
          cloneCount: node.cloneCount,
          trashed: trashedRef.current.has(node.id),
          x,
          y,
        });
        setHoveredId(node.aggregated ? null : node.id);
        if (node.aggregated) {
          if (aggHit) {
            // Search active: the sidebar shows the matched members.
            setAggregate({
              parentId: node.id,
              name: node.name,
              size: node.size,
              items: aggHit.items.map((m) => ({
                id: m.id,
                name: m.name,
                size: m.size,
                isDir: m.isDir,
                aggregated: false,
                childCount: 1,
                children: [],
              })),
            });
          } else if (!searchResults) {
            setAggregate((cur) => {
              if (cur && cur.parentId === node.id) return cur;
              const next = { parentId: node.id, name: node.name, size: node.size, items: null };
              aggregateItems(
                node.id,
                currentId.current,
                shrinkRef.current,
                currentId.current === 0 ? capacityRef.current : undefined,
              )
                .then((items) =>
                  setAggregate((latest) =>
                    latest && latest.parentId === node.id ? { ...latest, items } : latest,
                  ),
                )
                .catch(() => setAggregate(null));
              return next;
            });
          }
        } else {
          setAggregate(null);
        }
      } else {
        setTooltip(null);
        setHoveredId(null);
      }
    },
    [searchResults],
  );

  const handleActivate = useCallback(
    (node: SubtreeNode) => {
      if (dragHappened.current) return; // click at the end of a drag
      if (node.isDir && node.childCount > 0) navigate(node.id);
    },
    [navigate],
  );

  // Sidebar row hover → highlight only that item in the chart. Search
  // results that aren't rendered arcs resolve to their "smaller items"
  // group when one contains them.
  const handleFocus = useCallback(
    (f: { id: number; aggregated: boolean } | null) => {
      if (!f || f.aggregated) {
        setFocus(f);
        return;
      }
      if (searchResults && !searchResults.lit.has(f.id)) {
        for (const [parentId, agg] of searchResults.aggregates) {
          if (agg.items.some((i) => i.id === f.id)) {
            setFocus({ id: parentId, aggregated: true });
            return;
          }
        }
        setFocus(null);
        return;
      }
      setFocus(f);
    },
    [searchResults],
  );

  const handleContextMenu = useCallback((node: SubtreeNode, x: number, y: number) => {
    setMenu({ node, x, y });
  }, []);

  // Drag-to-trash: mousedown arms a potential drag; moving past a small
  // threshold starts it; dropping on the trash button stages the item.
  const handleDragStart = useCallback((node: SubtreeNode, e: React.MouseEvent) => {
    dragPending.current = { node, x: e.clientX, y: e.clientY };
  }, []);

  useEffect(() => {
    const isDeletable = (n: SubtreeNode) => n.id > 0 && !n.aggregated;
    const move = (e: MouseEvent) => {
      const active = dragRef.current;
      if (active) {
        setDrag({ node: active.node, x: e.clientX, y: e.clientY });
        return;
      }
      const p = dragPending.current;
      if (p && Math.hypot(e.clientX - p.x, e.clientY - p.y) > 6) {
        dragHappened.current = true;
        setDrag({ node: p.node, x: e.clientX, y: e.clientY });
      }
    };
    const up = (e: MouseEvent) => {
      const active = dragRef.current;
      dragPending.current = null;
      if (!active) return;
      setDrag(null);
      const wrap = document.querySelector(".trash-fab-wrap");
      if (wrap && isDeletable(active.node)) {
        const r = wrap.getBoundingClientRect();
        if (e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom) {
          setTrashed((cur) => {
            const next = new Map(cur);
            next.set(active.node.id, {
              id: active.node.id,
              name: active.node.name,
              size: active.node.size,
            });
            return next;
          });
        }
      }
      // Let the synthetic click after mouseup see the flag, then reset.
      setTimeout(() => (dragHappened.current = false), 0);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  }, []);

  /** Toggle an item in the in-app Trash (staging only; nothing is deleted
   *  until the Trash is emptied). */
  const toggleTrash = useCallback((node: SubtreeNode) => {
    setTrashed((cur) => {
      const next = new Map(cur);
      if (next.has(node.id)) {
        next.delete(node.id);
      } else {
        next.set(node.id, { id: node.id, name: node.name, size: node.size });
      }
      return next;
    });
  }, []);

  const handleEmptyTrash = useCallback(() => {
    const ids = [...trashed.keys()];
    if (ids.length === 0) return;
    setTrashBusy(true);
    emptyTrash(ids)
      .then((r) => {
        setTrashed((cur) => {
          const next = new Map(cur);
          // Keep only items that failed to delete.
          for (const id of ids) next.delete(id);
          return next;
        });
        if (r.failed.length > 0) {
          setError(`${r.failed.length} items could not be deleted: ${r.failed[0]}`);
        }
        // If the current view was inside a deleted item, climb to the
        // nearest surviving ancestor.
        const chain = view?.ancestors ?? [];
        const deletedIdx = chain.findIndex((a) => ids.includes(a.id));
        if (deletedIdx > 0) {
          navigate(chain[deletedIdx - 1].id);
        } else {
          navigate(currentId.current, { keepUi: true });
        }
      })
      .catch((e) => setError(String(e)))
      .finally(() => setTrashBusy(false));
  }, [trashed, navigate, view]);

  if (!view) {
    return (
      <div className="explorer-loading" data-tauri-drag-region>
        {scanning ? "Starting scan…" : "Preparing chart…"}
      </div>
    );
  }

  const crumbs: Crumb[] = view.ancestors;
  const isRoot = crumbs.length <= 1;

  return (
    <div className="explorer">
      <header className="topbar" data-tauri-drag-region>
        <button className="crumb crumb-disks" onClick={onBackToDisks}>
          Disks and Folders
        </button>
        {crumbs.map((c, i) => (
          <button
            key={c.id}
            className={"crumb" + (i === crumbs.length - 1 ? " current" : "")}
            onClick={() => navigate(c.id)}
            onContextMenu={(e) => {
              e.preventDefault();
              e.stopPropagation();
              setMenu({
                node: {
                  id: c.id,
                  name: i === 0 ? volumeName : c.name,
                  size: c.id === view.node.id ? view.node.size : 0,
                  isDir: true,
                  aggregated: false,
                  childCount: 1,
                  children: [],
                },
                x: e.clientX,
                y: e.clientY,
                hideExpand: true,
              });
            }}
          >
            {i === 0 ? volumeName : c.name}
          </button>
        ))}
        <button
          className="mode-toggle"
          title={settings.chartMode === "circle" ? "Switch to line view" : "Switch to circle view"}
          onClick={() =>
            onSettingsChange({ chartMode: settings.chartMode === "circle" ? "line" : "circle" })
          }
        >
          {settings.chartMode === "circle" ? "☰" : "◔"}
        </button>
        {scanning && (
          <>
            <span className="scan-stats">
              scanning · {formatCount(progress?.files ?? 0)} files ·{" "}
              {formatCount(progress?.dirs ?? 0)} folders
            </span>
            <button
              className="cancel-btn topbar-cancel"
              onClick={() => {
                void cancelScan();
                onBackToDisks();
              }}
            >
              Cancel
            </button>
          </>
        )}
        {!scanning && scan.cloneGroups > 0 && (
          <label className="shrink-toggle">
            <input
              type="checkbox"
              checked={shrinkClones}
              onChange={(e) =>
                onSettingsChange({ cloneDisplay: e.target.checked ? "shrink" : "translucent" })
              }
            />
            Shrink clones
            <span className="help-icon">
              ?
              <span className="help-tip">
                {scan.cloneGroups} groups of identical APFS clones were detected (
                {formatBytes(scan.cloneDuplicatedBytes)} of duplicated references). Clones share
                disk blocks: the copies take almost no extra space and deleting one frees almost
                nothing. When enabled, each group is counted once — at its alphabetically first
                path — and the other copies collapse to zero so the chart reflects real usage.
              </span>
            </span>
          </label>
        )}
      </header>

      {error && (
        <div className="error-banner" onClick={() => setError(null)}>
          {error} (click to dismiss)
        </div>
      )}

      <div className="explorer-body">
        <div className="chart-area">
          <Sunburst
            root={view.node}
            mode={settings.chartMode}
            theme={settings.theme}
            cloneStyle={settings.cloneDisplay === "normal" ? "normal" : "translucent"}
            capacityBytes={isRoot ? effectiveCapacity : undefined}
            litIds={searchResults ? searchResults.lit : null}
            aggHits={searchResults ? searchResults.aggregates : null}
            focus={focus}
            trashedIds={trashed.size > 0 ? new Set(trashed.keys()) : null}
            hoveredId={hoveredId}
            onHover={handleHover}
            onActivate={handleActivate}
            onContextMenu={handleContextMenu}
            onDragStart={handleDragStart}
            onCenterClick={goUp}
            canGoUp={!isRoot}
          />
          {tooltip && (
            <div
              className="tooltip"
              style={{
                left: Math.min(tooltip.x + 14, window.innerWidth - 280),
                top: tooltip.y + 16,
              }}
            >
              <div className="tooltip-name">{tooltip.name}</div>
              <div className="tooltip-size">{formatBytes(tooltip.size)}</div>
              {tooltip.cloneOf && (
                <div className="tooltip-clone">APFS clone of {tooltip.cloneOf} — blocks shared, deleting frees little</div>
              )}
              {tooltip.cloneCount && (
                <div className="tooltip-clone">{tooltip.cloneCount} identical copies on disk (this one counted)</div>
              )}
              {tooltip.trashed && (
                <div className="tooltip-clone">Moved to Trash — deleted when you empty it</div>
              )}
            </div>
          )}
        </div>

        <Sidebar
          root={view.node}
          rootName={isRoot ? volumeName : view.node.name}
          freeBytes={isRoot ? scan?.freeBytes ?? null : null}
          capacityBytes={isRoot ? effectiveCapacity : undefined}
          hoveredId={hoveredId}
          aggregate={aggregate}
          theme={settings.theme}
          trashedIds={trashed.size > 0 ? new Set(trashed.keys()) : null}
          search={
            searchResults
              ? { query: searchQuery, total: searchResults.total, matches: searchResults.matches }
              : null
          }
          onCloseAggregate={() => setAggregate(null)}
          onHover={(n) => setHoveredId(n ? n.id : null)}
          onFocus={handleFocus}
          onDragStart={handleDragStart}
          onActivate={handleActivate}
        />
      </div>

      <footer className="statusbar">
        <span>{view.path}</span>
        <span className="status-right">
          {!scanning && scan.cloneGroups > 0
            ? `${scan.cloneGroups} clone groups (${formatBytes(scan.cloneDuplicatedBytes)} duplicated) · `
            : ""}
          {!scanning && scan.errorCount > 0
            ? `${scan.errorCount} items skipped (permissions) · `
            : ""}
          {watchLost ? "some changes may have been missed — rescan to be exact · " : ""}
          {scanning
            ? "scanning — sizes update live"
            : settings.watch
              ? "watching for changes · right-click a segment for actions"
              : "right-click a segment for actions"}
        </span>
      </footer>

      {drag && (
        <div className="drag-ghost" style={{ left: drag.x + 12, top: drag.y + 12 }}>
          {drag.node.name}
        </div>
      )}
      <TrashFab
        items={[...trashed.values()]}
        busy={trashBusy}
        canEmpty={!scanning}
        remote={remote ? volumeName : null}
        dragging={drag ? { deletable: drag.node.id > 0 && !drag.node.aggregated } : null}
        onRestore={(id) =>
          setTrashed((cur) => {
            const next = new Map(cur);
            next.delete(id);
            return next;
          })
        }
        onEmpty={handleEmptyTrash}
      />
      <SearchFab query={searchQuery} onQuery={setSearchQuery} />

      {menu && (
        <ContextMenu
          menu={menu}
          inTrash={trashed.has(menu.node.id)}
          localActions={!remote}
          onClose={() => setMenu(null)}
          onExpand={handleActivate}
          onReveal={(n) => void revealInFinder(n.id).catch((e) => setError(String(e)))}
          onTerminal={(n) => void openInTerminal(n.id).catch((e) => setError(String(e)))}
          onCopyPath={(n) => void copyPath(n.id).catch((e) => setError(String(e)))}
          onTrash={toggleTrash}
        />
      )}
    </div>
  );
}
