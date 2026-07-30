import { arc as d3arc } from "d3-shape";
import { memo, useMemo } from "react";
import { formatBytesParts } from "../format";
import type { SearchAggregate, SubtreeNode } from "../types";
import { ANCHOR, arcColor, layoutSunburst, ringGeometry, TAU, Theme } from "./layout";

const HOLE = 72;
const MAX_DEPTH = 15;

// Line (icicle) mode geometry: x = size share, y = depth.
const LINE_W = 1000;
const LINE_ROOT_H = 26;

export type ChartMode = "circle" | "line";

export interface SunburstProps {
  root: SubtreeNode;
  /** Circle (sunburst) or line (icicle: horizontal = size, vertical = depth). */
  mode?: ChartMode;
  theme?: Theme;
  /** Whether redundant clone copies render translucent or full color. */
  cloneStyle?: "translucent" | "normal";
  /** When set (volume scans), the full circle represents this many bytes
   *  and the unscanned/free remainder stays empty. */
  capacityBytes?: number;
  /** When set (search active), arcs whose id isn't in the set dim out. */
  litIds?: Set<number> | null;
  /** Aggregates (keyed by parent id) that contain search matches. */
  aggHits?: Map<number, SearchAggregate> | null;
  /** Sidebar hover: highlight only this arc (and its subtree), dim the
   *  rest. `aggregated` targets a "smaller items" arc of that parent. */
  focus?: { id: number; aggregated: boolean } | null;
  /** Items staged in the in-app Trash: dimmed (with their subtrees). */
  trashedIds?: Set<number> | null;
  hoveredId: number | null;
  onHover: (node: SubtreeNode | null, x: number, y: number) => void;
  onActivate: (node: SubtreeNode) => void;
  onContextMenu: (node: SubtreeNode, x: number, y: number) => void;
  /** Primary-button press on an item: potential drag-to-trash. */
  onDragStart?: (node: SubtreeNode, e: React.MouseEvent) => void;
  onCenterClick: () => void;
  canGoUp: boolean;
}

function SunburstImpl({
  root,
  mode = "circle",
  theme = "vibrant",
  cloneStyle = "translucent",
  capacityBytes,
  litIds,
  aggHits,
  focus,
  trashedIds,
  hoveredId,
  onHover,
  onActivate,
  onContextMenu,
  onDragStart,
  onCenterClick,
  canGoUp,
}: SunburstProps) {
  const arcs = useMemo(
    () => layoutSunburst(root, MAX_DEPTH, capacityBytes),
    [root, capacityBytes],
  );
  const gen = useMemo(
    () =>
      d3arc<{ i: number; o: number; a0: number; a1: number }>()
        .innerRadius((d) => d.i)
        .outerRadius((d) => d.o)
        .startAngle((d) => d.a0)
        .endAngle((d) => d.a1)
        .padAngle(0.002)
        .padRadius(200),
    [],
  );

  const [num, unit] = formatBytesParts(root.size);

  // Key of the sidebar-focused arc; its subtree shares the key prefix.
  const focusKey = focus
    ? arcs.find((a) => a.node.id === focus.id && a.node.aggregated === focus.aggregated)?.key
    : undefined;

  // Arcs are emitted parent-before-child, so one pass propagates the
  // trashed state down each staged subtree via key prefixes.
  const trashedKeys = new Set<string>();
  const isTrashed = (a: (typeof arcs)[number]) => {
    const parentKey = a.key.slice(0, a.key.lastIndexOf("/"));
    if (trashedIds?.has(a.node.id) || trashedKeys.has(parentKey)) {
      trashedKeys.add(a.key);
      return true;
    }
    return false;
  };

  const classFor = (a: (typeof arcs)[number], trashed: boolean) => {
    let cls =
      a.node.aggregated
        ? "arc arc-small"
        : a.inClone && cloneStyle === "translucent"
          ? "arc arc-clone"
          : "arc";
    if (trashed) {
      return cls + " arc-trashed";
    }
    const inFocus =
      focusKey !== undefined && (a.key === focusKey || a.key.startsWith(focusKey + "/"));
    if (focusKey !== undefined) {
      if (!inFocus) cls += " arc-dim";
    } else if (litIds) {
      if (a.node.aggregated) {
        // Aggregates containing matches brighten slightly; others dim.
        cls += aggHits?.has(a.node.id) ? " arc-agg-match" : " arc-dim";
      } else if (!litIds.has(a.node.id)) {
        cls += " arc-dim";
      }
    }
    return cls;
  };

  const isHighlighted = (a: (typeof arcs)[number]) =>
    (hoveredId !== null && a.node.id === hoveredId && !a.node.aggregated) ||
    a.key === focusKey ||
    // Aggregates containing search matches render in their highlighted state.
    (!!litIds && a.node.aggregated && !!aggHits?.has(a.node.id));

  // Pseudo-node for hovering the empty (free space) region.
  const total = Math.max(root.size, 1);
  const denom = Math.max(capacityBytes ?? total, total);
  const freeBytes = denom - total;
  const freeNode: SubtreeNode | null =
    freeBytes > 0
      ? {
          id: -1,
          name: "Free space",
          size: freeBytes,
          isDir: false,
          aggregated: false,
          childCount: 0,
          children: [],
        }
      : null;

  const handlers = (a: (typeof arcs)[number]) => ({
    onMouseMove: (e: React.MouseEvent) => onHover(a.node, e.clientX, e.clientY),
    onMouseDown: (e: React.MouseEvent) => {
      if (e.button === 0) onDragStart?.(a.node, e);
    },
    onClick: (e: React.MouseEvent) => {
      // Guard: some WebKit right-click paths also emit click.
      if (e.button !== 0 || e.ctrlKey) return;
      e.stopPropagation();
      if (!a.node.aggregated) onActivate(a.node);
    },
    onAuxClick: (e: React.MouseEvent) => e.preventDefault(),
    onContextMenu: (e: React.MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (!a.node.aggregated) onContextMenu(a.node, e.clientX, e.clientY);
    },
  });

  if (mode === "line") {
    // Flame graph, growing bottom-up: the depth bands sit directly on a
    // thin baseline that extends across the full capacity (free space to
    // the right of the used width); the total label sits under the line,
    // centered on the used portion.
    const contentW = (total / denom) * LINE_W;
    const bandsH = ringGeometry(MAX_DEPTH - 1, 0).outer;
    const lineY = bandsH;
    const height = bandsH + 2 + LINE_ROOT_H;

    return (
      <svg
        className="sunburst line-chart"
        viewBox={`0 0 ${LINE_W} ${height}`}
        onMouseLeave={() => onHover(null, 0, 0)}
      >
        {/* Baseline touching the segments, extending over free space */}
        <rect x={0} y={lineY} width={LINE_W} height={2} className="baseline" />
        {freeNode && (
          <rect
            x={contentW}
            y={0}
            width={Math.max(LINE_W - contentW, 0)}
            height={height}
            className="arc-free"
            onMouseMove={(e) => {
              e.stopPropagation();
              onHover(freeNode, e.clientX, e.clientY);
            }}
          />
        )}
        <text
          className={"line-root-label" + (canGoUp ? " clickable" : "")}
          x={Math.max(contentW / 2, 30)}
          y={lineY + 18}
          textAnchor="middle"
          onClick={canGoUp ? onCenterClick : undefined}
        >
          {canGoUp ? "‹ " : ""}
          {num} {unit}
        </text>
        {arcs.map((a) => {
          const f0 = (a.a0 - ANCHOR) / TAU;
          const f1 = (a.a1 - ANCHOR) / TAU;
          const geo = ringGeometry(a.depth, 0);
          return (
            <rect
              key={a.key}
              x={f0 * LINE_W}
              y={lineY - geo.outer}
              width={Math.max((f1 - f0) * LINE_W, 0.5)}
              height={geo.outer - geo.inner}
              fill={arcColor(a.hue, a.depth, isHighlighted(a), theme)}
              className={classFor(a, isTrashed(a))}
              {...handlers(a)}
            />
          );
        })}
      </svg>
    );
  }

  const size = 2 * ringGeometry(MAX_DEPTH - 1, HOLE).outer + 24;
  const half = size / 2;

  return (
    <svg
      className="sunburst"
      viewBox={`${-half} ${-half} ${size} ${size}`}
      onMouseLeave={() => onHover(null, 0, 0)}
    >
      {/* Free-space gap: no visual, hover anywhere in it for the size */}
      {freeNode && (
        <path
          d={
            gen({
              i: HOLE,
              o: ringGeometry(MAX_DEPTH - 1, HOLE).outer,
              a0: ANCHOR + (total / denom) * TAU,
              a1: ANCHOR + TAU,
            }) ?? undefined
          }
          className="arc-free"
          onMouseMove={(e) => {
            e.stopPropagation();
            onHover(freeNode, e.clientX, e.clientY);
          }}
        />
      )}
      {arcs.map((a) => {
        const { inner, outer } = ringGeometry(a.depth, HOLE);
        const d = gen({ i: inner, o: outer, a0: a.a0, a1: a.a1 }) ?? undefined;
        return (
          <path
            key={a.key}
            d={d}
            fill={arcColor(a.hue, a.depth, isHighlighted(a), theme)}
            className={classFor(a, isTrashed(a))}
            {...handlers(a)}
          />
        );
      })}
      <circle
        r={HOLE}
        className={canGoUp ? "center-circle clickable" : "center-circle"}
        onClick={onCenterClick}
        onMouseMove={(e) => {
          e.stopPropagation();
          onHover(null, 0, 0);
        }}
      >
        <title>{canGoUp ? "Go up one level" : ""}</title>
      </circle>
      <text className="center-number" y={2} textAnchor="middle">
        {num}
      </text>
      <text className="center-unit" y={28} textAnchor="middle">
        {unit}
      </text>
    </svg>
  );
}

export const Sunburst = memo(SunburstImpl);
