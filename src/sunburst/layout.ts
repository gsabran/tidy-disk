import type { SubtreeNode } from "../types";

export interface ArcDatum {
  node: SubtreeNode;
  depth: number; // 0 = first ring around the hole
  a0: number; // d3 convention: 0 = 12 o'clock, clockwise positive
  a1: number;
  hue: number;
  /** Inside a redundant clone copy (rendered translucent). */
  inClone: boolean;
  key: string;
}

export const TAU = Math.PI * 2;
/** Content is anchored at 0° (3 o'clock, +π/2 in d3's convention where 0 =
 *  12 o'clock and clockwise is positive). The largest item starts at the
 *  anchor and successive items continue clockwise; the empty remainder
 *  (free / not-yet-scanned space) sits between the content's end and the
 *  anchor, filling up as the scan progresses. */
export const ANCHOR = Math.PI / 2;
/** Arcs spanning less than this are dropped (unreadable at any radius). */
const MIN_SPAN = 0.0025;

/** Hue from an absolute chart angle: one full turn = the full color wheel. */
export function hueAt(mid: number): number {
  const f = (((mid % TAU) + TAU) % TAU) / TAU;
  return f * 360;
}

/** Hue for a child given its cumulative clockwise mid-angle (pre-anchor),
 *  as computed by the sidebar's mirror of the layout. */
export function hueForCwMid(cwMid: number): number {
  return hueAt(ANCHOR + cwMid);
}

/**
 * Angle-proportional sunburst layout. The root's children share the circle;
 * each node's children subdivide the parent's span. Because a directory's
 * own blocks (and trimmed-out entries) take space, children may not fill
 * the parent span completely — the remainder is simply left empty.
 *
 * When `capacityBytes` is given (volume scans), the full circle represents
 * the volume capacity instead of the scanned total: the unused portion
 * stays empty (free space), and during a progressive scan arcs only grow
 * monotonically into their final positions.
 *
 * The largest item starts at 0° (horizontal, 3 o'clock) with successive
 * items continuing clockwise; the empty remainder fills up as the scan
 * progresses. Every arc's hue is the position of its mid-angle on the
 * color wheel.
 */
export function layoutSunburst(
  root: SubtreeNode,
  maxDepth: number,
  capacityBytes?: number,
): ArcDatum[] {
  const arcs: ArcDatum[] = [];
  const total = Math.max(root.size, 1);
  const denom = Math.max(capacityBytes ?? total, total);

  function place(
    children: SubtreeNode[],
    a0: number,
    span: number,
    parentSize: number,
    depth: number,
    inClone: boolean,
    keyPrefix: string,
  ) {
    if (depth >= maxDepth) return;
    let cursor = a0;
    for (let i = 0; i < children.length; i++) {
      const child = children[i];
      const childSpan = (child.size / Math.max(parentSize, 1)) * span;
      if (childSpan < MIN_SPAN) {
        cursor += childSpan;
        continue;
      }
      const key = `${keyPrefix}/${child.id}:${child.name}`;
      const childInClone = inClone || !!child.cloneOf;
      arcs.push({
        node: child,
        depth,
        a0: cursor,
        a1: cursor + childSpan,
        hue: 0,
        inClone: childInClone,
        key,
      });
      if (child.children.length > 0) {
        place(child.children, cursor, childSpan, child.size, depth + 1, childInClone, key);
      }
      cursor += childSpan;
    }
  }

  place(root.children, 0, TAU * (total / denom), total, 0, false, "r");

  // Rotate so content starts at 3 o'clock, then derive each arc's hue
  // from its final mid-angle position on the wheel.
  for (const a of arcs) {
    a.a0 += ANCHOR;
    a.a1 += ANCHOR;
    a.hue = a.node.aggregated ? -1 : hueAt((a.a0 + a.a1) / 2);
  }
  return arcs;
}

export interface RingGeometry {
  inner: number;
  outer: number;
}

/** Ring radii: the first 5 rings share one height, the next 10 are 1/4. */
export function ringGeometry(depth: number, holeRadius: number): RingGeometry {
  let inner = holeRadius;
  for (let d = 0; d < depth; d++) inner += ringThickness(d);
  return { inner, outer: inner + ringThickness(depth) };
}

const RING_H = 44;

export function ringThickness(depth: number): number {
  return depth < 5 ? RING_H : RING_H / 4;
}

export type Theme =
  | "vibrant"
  | "pastel"
  | "muted"
  | "neon"
  | "ocean"
  | "sunset"
  | "forest"
  | "candy"
  | "earth"
  | "ice"
  | "mono"
  | "retro";

export const THEME_OPTIONS: { key: Theme; label: string }[] = [
  { key: "vibrant", label: "Vibrant" },
  { key: "pastel", label: "Pastel" },
  { key: "muted", label: "Muted" },
  { key: "neon", label: "Neon" },
  { key: "ocean", label: "Ocean" },
  { key: "sunset", label: "Sunset" },
  { key: "forest", label: "Forest" },
  { key: "candy", label: "Candy" },
  { key: "earth", label: "Earth" },
  { key: "ice", label: "Ice" },
  { key: "mono", label: "Monochrome" },
  { key: "retro", label: "Retro" },
];

/** Remap a 0–360 position hue into the [a, b] range (b may exceed 360). */
const remap = (h: number, a: number, b: number) => (a + (h / 360) * (b - a) + 360) % 360;

/** Each theme maps (position hue, depth) → final HSL. Position hue always
 *  follows the item's place in the chart, so colors stay stable. */
const THEMES: Record<Theme, (h: number, d: number) => { h: number; s: number; l: number }> = {
  vibrant: (h, d) => ({ h, s: Math.max(78 - d * 1.5, 62), l: Math.min(54 + d * 2, 72) }),
  pastel: (h, d) => ({ h, s: Math.max(48 - d, 36), l: Math.min(68 + d * 1.2, 80) }),
  muted: (h, d) => ({ h, s: Math.max(34 - d, 24), l: Math.min(48 + d * 2, 64) }),
  neon: (h, d) => ({ h, s: 96, l: Math.min(56 + d * 2.2, 74) }),
  ocean: (h, d) => ({ h: remap(h, 150, 290), s: Math.max(70 - d, 55), l: Math.min(52 + d * 2, 70) }),
  sunset: (h, d) => ({ h: remap(h, 300, 425), s: Math.max(82 - d, 66), l: Math.min(56 + d * 2, 72) }),
  forest: (h, d) => ({ h: remap(h, 55, 170), s: Math.max(52 - d, 38), l: Math.min(44 + d * 2.2, 64) }),
  candy: (h, d) => ({ h: remap(h, 270, 440), s: Math.max(75 - d, 60), l: Math.min(62 + d * 1.8, 78) }),
  earth: (h, d) => ({ h: remap(h, 12, 90), s: Math.max(46 - d, 32), l: Math.min(48 + d * 2, 66) }),
  ice: (h, d) => ({ h: remap(h, 175, 250), s: Math.max(45 - d, 32), l: Math.min(62 + d * 1.8, 78) }),
  mono: (h, d) => ({ h: 215, s: 55, l: Math.min(30 + (h / 360) * 32 + d * 1.5, 74) }),
  retro: (h, d) => ({ h: remap(h, 20, 200), s: Math.max(58 - d, 44), l: Math.min(52 + d * 2, 68) }),
};

export function arcColor(
  hue: number,
  depth: number,
  highlighted: boolean,
  theme: Theme = "vibrant",
): string {
  if (hue < 0) {
    // Aggregated "smaller items" — near-background dark gray.
    const l = 22 + Math.min(depth * 1.2, 8);
    return `hsl(222 8% ${(l + (highlighted ? 8 : 0)).toFixed(1)}%)`;
  }
  const c = THEMES[theme](hue, depth);
  return `hsl(${c.h.toFixed(1)} ${c.s.toFixed(0)}% ${Math.min(c.l + (highlighted ? 8 : 0), 86).toFixed(1)}%)`;
}
