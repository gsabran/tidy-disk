import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  aggregateItems,
  cancelScan,
  copyPath,
  emptyTrash,
  getSubtree,
  listStaged,
  onTrashChanged,
  onTreeUpdated,
  onWatchLost,
  openInTerminal,
  revealInFinder,
  searchView,
  setWatch,
  stageNode,
  unstagePath,
} from "../api";
import type { AssistantChat } from "../assistant";
import { formatBytes, formatCount } from "../format";
import { Sunburst } from "../sunburst/Sunburst";
import type { Settings } from "../settings";
import type {
  AssistantContext,
  ContextItem,
  Crumb,
  ScanDone,
  ScanProgress,
  SearchAggregate,
  SearchMatch,
  StagedItem,
  SubtreeNode,
  SubtreeResponse,
} from "../types";
import { AssistantFab, AssistantPanel } from "./AssistantPanel";
import { ContextMenu, MenuState } from "./ContextMenu";
import { SearchFab } from "./SearchFab";
import { Sidebar } from "./Sidebar";
import { TrashFab } from "./TrashFab";

const joinPath = (base: string, name: string) =>
  base.endsWith("/") ? base + name : `${base}/${name}`;

function contextItem(node: SubtreeNode, parentPath: string): ContextItem {
  return node.aggregated
    ? { path: parentPath, size: node.size, isDir: false, aggregatedCount: node.childCount }
    : { path: joinPath(parentPath, node.name), size: node.size, isDir: node.isDir };
}

/** The item with `id` in the rendered view (depth-first), as context. */
function findInView(node: SubtreeNode, path: string, id: number, aggregated: boolean): ContextItem | null {
  for (const c of node.children) {
    if (c.id === id && c.aggregated === aggregated) return contextItem(c, path);
    if (!c.aggregated && c.children.length > 0) {
      const hit = findInView(c, joinPath(path, c.name), id, aggregated);
      if (hit) return hit;
    }
  }
  return null;
}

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
  assistant,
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
  /** Local AI agent chat (local scans only: its tools act on this Mac). */
  assistant: AssistantChat;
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
  /** The in-app Trash, owned by the backend (the assistant stages too). */
  const [staged, setStaged] = useState<StagedItem[]>([]);
  const trashedIds = useMemo(
    () => new Set(staged.flatMap((i) => (i.nodeId == null ? [] : [i.nodeId]))),
    [staged],
  );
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
  const [chatOpen, setChatOpen] = useState(false);
  /** Last item hovered or right-clicked in the current view (chat context). */
  const lastFocused = useRef<{ id: number; aggregated: boolean } | null>(null);
  /** Hovers only count once the pointer rests (not when merely crossing). */
  const focusDwell = useRef<ReturnType<typeof setTimeout> | null>(null);
  const showChat = chatOpen && !remote;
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
  const trashedIdsRef = useRef(trashedIds);
  trashedIdsRef.current = trashedIds;
  const stagedRef = useRef(staged);
  stagedRef.current = staged;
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
      lastFocused.current = null;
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

  useEffect(() => {
    listStaged().then(setStaged).catch(() => {});
    const sub = onTrashChanged(setStaged);
    return () => {
      sub.then((un) => un());
    };
  }, []);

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
      if (focusDwell.current) clearTimeout(focusDwell.current);
      focusDwell.current = node
        ? setTimeout(() => (lastFocused.current = { id: node.id, aggregated: node.aggregated }), 500)
        : null;
      if (node) {
        const aggHit =
          node.aggregated && searchResults ? searchResults.aggregates.get(node.id) : undefined;
        setTooltip({
          name: aggHit ? `${aggHit.matchedMembers} smaller items matched` : node.name,
          size: node.size,
          cloneOf: node.cloneOf,
          cloneCount: node.cloneCount,
          trashed: trashedIdsRef.current.has(node.id),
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
    lastFocused.current = { id: node.id, aggregated: node.aggregated };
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
          stageNode(active.node.id, active.node.name, active.node.size).catch((err) =>
            setError(String(err)),
          );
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
    const existing = stagedRef.current.find((i) => i.nodeId === node.id);
    const op = existing
      ? unstagePath(existing.path)
      : stageNode(node.id, node.name, node.size);
    op.catch((e) => setError(String(e)));
  }, []);

  const handleEmptyTrash = useCallback(() => {
    if (staged.length === 0) return;
    setTrashBusy(true);
    emptyTrash()
      .then((r) => {
        const ids = r.deletedIds;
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
  }, [staged, navigate, view]);

  /** What the user sees, for the assistant (read at send time). */
  const getAssistantContext = (): AssistantContext | null => {
    if (!view) return null;
    const f = lastFocused.current;
    return {
      viewPath: view.path,
      viewSize: view.node.size,
      visible: [...view.node.children]
        .sort((a, b) => b.size - a.size)
        .map((c) => contextItem(c, view.path)),
      search:
        searchResults && searchQuery.trim() !== ""
          ? { query: searchQuery.trim(), total: searchResults.total }
          : null,
      focused: f ? findInView(view.node, view.path, f.id, f.aggregated) : null,
      scanning,
    };
  };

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
          {settings.chartMode === "circle" ? (
            <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden>
              <path
                d="M2.5 4h11M2.5 8h11M2.5 12h11"
                stroke="currentColor"
                strokeWidth="1.6"
                strokeLinecap="round"
              />
            </svg>
          ) : (
            <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden>
              <circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" strokeWidth="1.5" />
              <path d="M8 8V2.4A5.6 5.6 0 0 1 13.6 8Z" fill="currentColor" />
            </svg>
          )}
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
            trashedIds={trashedIds.size > 0 ? trashedIds : null}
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

        {showChat ? (
          <AssistantPanel
            chat={assistant}
            getContext={getAssistantContext}
            onClose={() => setChatOpen(false)}
          />
        ) : (
          <Sidebar
            root={view.node}
            rootName={isRoot ? volumeName : view.node.name}
            freeBytes={isRoot ? scan?.freeBytes ?? null : null}
            capacityBytes={isRoot ? effectiveCapacity : undefined}
            hoveredId={hoveredId}
            aggregate={aggregate}
            theme={settings.theme}
            trashedIds={trashedIds.size > 0 ? trashedIds : null}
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
        )}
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
        items={staged}
        busy={trashBusy}
        canEmpty={!scanning}
        remote={remote ? volumeName : null}
        dragging={drag ? { deletable: drag.node.id > 0 && !drag.node.aggregated } : null}
        onRestore={(path) => void unstagePath(path).catch((e) => setError(String(e)))}
        onEmpty={handleEmptyTrash}
      />
      <SearchFab query={searchQuery} onQuery={setSearchQuery} />
      {!remote && !showChat && <AssistantFab chat={assistant} onOpen={() => setChatOpen(true)} />}

      {menu && (
        <ContextMenu
          menu={menu}
          inTrash={trashedIds.has(menu.node.id)}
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
