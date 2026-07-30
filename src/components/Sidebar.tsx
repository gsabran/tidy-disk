import { formatBytes } from "../format";
import { arcColor, hueForCwMid, Theme } from "../sunburst/layout";
import type { SearchMatch, SubtreeNode } from "../types";

const TAU = Math.PI * 2;

/** Hue of a top-level child, mirroring the sunburst layout formula. */
function childHue(root: SubtreeNode, child: SubtreeNode, capacityBytes?: number): number {
  let cursor = 0;
  const total = Math.max(root.size, 1);
  const denom = Math.max(capacityBytes ?? total, total);
  for (const c of root.children) {
    const span = (c.size / denom) * TAU;
    if (c === child) {
      if (c.aggregated) return -1;
      return hueForCwMid(cursor + span / 2);
    }
    cursor += span;
  }
  return -1;
}

export interface AggregateView {
  parentId: number;
  name: string;
  size: number;
  items: SubtreeNode[] | null;
}

export function Sidebar({
  root,
  rootName,
  freeBytes,
  capacityBytes,
  hoveredId,
  aggregate,
  search,
  trashedIds,
  theme = "vibrant",
  onDragStart,
  onCloseAggregate,
  onHover,
  onFocus,
  onActivate,
}: {
  root: SubtreeNode;
  rootName: string;
  freeBytes: number | null;
  capacityBytes?: number;
  hoveredId: number | null;
  aggregate?: AggregateView | null;
  search?: { query: string; total: number; matches: SearchMatch[] } | null;
  trashedIds?: Set<number> | null;
  theme?: Theme;
  onDragStart?: (node: SubtreeNode, e: React.MouseEvent) => void;
  onCloseAggregate?: () => void;
  onHover: (node: SubtreeNode | null) => void;
  /** Row hover: highlight only this item in the chart (aggregated=true
   *  targets the parent's "smaller items" arc). */
  onFocus?: (focus: { id: number; aggregated: boolean } | null) => void;
  onActivate: (node: SubtreeNode) => void;
}) {
  // Hovering a matched aggregate takes precedence over the match list.
  if (search && !aggregate) {
    return (
      <aside className="sidebar">
        <div className="sidebar-header">
          <span className="sidebar-title muted-title">“{search.query}”</span>
          <span className="sidebar-total">
            {search.total > search.matches.length
              ? `${search.matches.length} of ${search.total.toLocaleString("en-US")}`
              : `${search.total} matches`}
          </span>
        </div>
        <ul className="sidebar-list">
          {search.matches.map((m) => (
            <li
              key={m.id}
              className="sidebar-row"
              title={m.path}
              onMouseEnter={() => onFocus?.({ id: m.id, aggregated: false })}
              onMouseLeave={() => onFocus?.(null)}
              onMouseDown={(e) =>
                e.button === 0 &&
                onDragStart?.(
                  {
                    id: m.id,
                    name: m.name,
                    size: m.size,
                    isDir: m.isDir,
                    aggregated: false,
                    childCount: 1,
                    children: [],
                  },
                  e,
                )
              }
              onClick={() =>
                m.isDir &&
                onActivate({
                  id: m.id,
                  name: m.name,
                  size: m.size,
                  isDir: true,
                  aggregated: false,
                  childCount: 1,
                  children: [],
                })
              }
            >
              <span className="dot" style={{ background: "#6b717c" }} />
              <span className="row-name">{m.name}</span>
              <span className="row-size">{formatBytes(m.size)}</span>
            </li>
          ))}
        </ul>
      </aside>
    );
  }

  // Hovering a "smaller objects" arc: list its folded items instead.
  if (aggregate) {
    return (
      <aside className="sidebar">
        <div className="sidebar-header">
          <span className="sidebar-title muted-title">smaller objects…</span>
          <span className="sidebar-total">{formatBytes(aggregate.size)}</span>
        </div>
        {aggregate.items === null ? (
          <div className="sidebar-loading">Loading…</div>
        ) : (
          <ul
            className="sidebar-list"
            onMouseEnter={() => onFocus?.({ id: aggregate.parentId, aggregated: true })}
            onMouseLeave={() => onFocus?.(null)}
          >
            {aggregate.items.map((c, i) => (
              <li
                key={`${c.id}-${i}`}
                className={"sidebar-row" + (c.cloneOf ? " clone" : "")}
                title={c.cloneOf ? `APFS clone of ${c.cloneOf}` : undefined}
                onClick={() => c.isDir && onActivate(c)}
              >
                <span className="dot" style={{ background: "#6b717c" }} />
                <span className="row-name">
                  {c.name}
                  {c.cloneOf ? " ⧉" : ""}
                </span>
                <span className="row-size">{formatBytes(c.size)}</span>
              </li>
            ))}
          </ul>
        )}
        {onCloseAggregate && (
          <button className="sidebar-back" onClick={onCloseAggregate}>
            ‹ back
          </button>
        )}
      </aside>
    );
  }

  return (
    <aside className="sidebar">
      <div className="sidebar-header">
        <span className="sidebar-title">{rootName}</span>
        <span className="sidebar-total">{formatBytes(root.size)}</span>
      </div>
      <ul className="sidebar-list">
        {root.children.map((c, i) => {
          const hue = childHue(root, c, capacityBytes);
          return (
            <li
              key={`${c.id}-${i}`}
              className={
                "sidebar-row" +
                (c.aggregated ? " muted" : "") +
                (c.cloneOf ? " clone" : "") +
                (!c.aggregated && trashedIds?.has(c.id) ? " trashed" : "") +
                (hoveredId === c.id && !c.aggregated ? " hovered" : "")
              }
              title={
                !c.aggregated && trashedIds?.has(c.id)
                  ? "Moved to Trash"
                  : c.cloneOf
                    ? `APFS clone of ${c.cloneOf}`
                    : undefined
              }
              onMouseEnter={() => {
                if (!c.aggregated) onHover(c);
                onFocus?.({ id: c.id, aggregated: c.aggregated });
              }}
              onMouseLeave={() => {
                onHover(null);
                onFocus?.(null);
              }}
              onMouseDown={(e) => e.button === 0 && onDragStart?.(c, e)}
              onClick={() => !c.aggregated && c.isDir && onActivate(c)}
            >
              <span className="dot" style={{ background: arcColor(hue, 0, false, theme) }} />
              <span className="row-name">
                {c.aggregated ? "smaller objects…" : c.name}
                {c.cloneOf ? " ⧉" : ""}
                {c.cloneCount ? ` ⧉×${c.cloneCount}` : ""}
              </span>
              <span className="row-size">{formatBytes(c.size)}</span>
            </li>
          );
        })}
      </ul>
      {freeBytes !== null && (
        <>
          <div className="sidebar-sep" />
          <ul className="sidebar-list">
            <li className="sidebar-row muted">
              <span className="dot" style={{ background: "#555a63" }} />
              <span className="row-name">free space</span>
              <span className="row-size">{formatBytes(freeBytes)}</span>
            </li>
          </ul>
        </>
      )}
    </aside>
  );
}
