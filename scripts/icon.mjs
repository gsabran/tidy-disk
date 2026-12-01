#!/usr/bin/env node
// Generates the app icon from one description of the "calm sunburst":
//
//   src-tauri/icons/AppIcon.icon/   Icon Composer document (macOS 26+ Liquid
//                                   Glass icon). The bundler compiles it into
//                                   Assets.car with actool.
//   src-tauri/icons/icon.svg        Flat icon on Apple's 1024 grid, the source
//                                   for `pnpm tauri icon` (icns for older
//                                   macOS, png, ico, ...).
//   <dir>/icon-square.svg           With `--square <dir>`: full-bleed art for
//                                   iOS and Android, which mask it themselves.
//
// After changing anything here:
//   node scripts/icon.mjs --square /tmp/icon
//   pnpm tauri icon src-tauri/icons/icon.svg
//   pnpm tauri icon /tmp/icon/icon-square.svg -o /tmp/icon/out
//   cp -R /tmp/icon/out/ios/. src-tauri/icons/ios/
//   cp -R /tmp/icon/out/android/. src-tauri/icons/android/

import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ICONS = join(dirname(fileURLToPath(import.meta.url)), "../src-tauri/icons");

const BG_TOP = "#212B49";
const BG_BOTTOM = "#0C1120";
const COLORS = { teal: "#3DD6C3", blue: "#5B8CFF", violet: "#A57BFF", coral: "#FF7F6E" };

// Radii in percent of the icon's width, angles in degrees clockwise from 12
// o'clock. `tint` lightens a segment toward white.
const RINGS = [
  {
    name: "Inner",
    r0: 12, r1: 23,
    segments: [[0, 150, "teal", 0], [150, 255, "blue", 0], [255, 318, "violet", 0], [318, 360, "coral", 0]],
  },
  {
    name: "Middle",
    r0: 24.8, r1: 32,
    segments: [
      [0, 92, "teal", 0.26], [92, 150, "teal", 0.38], [150, 212, "blue", 0.26],
      [212, 255, "blue", 0.38], [255, 300, "violet", 0.26], [318, 346, "coral", 0.38],
    ],
  },
  {
    name: "Outer",
    r0: 33.8, r1: 38.5,
    segments: [[0, 58, "teal", 0.52], [150, 192, "blue", 0.52], [255, 282, "violet", 0.52]],
  },
];
/** Constant-width gap between segments, in percent of the icon's width. */
const GAP = 1.8;

const fmt = (n) => +n.toFixed(2);
const mix = (hex, t) =>
  "#" +
  [1, 3, 5]
    .map((i) => Math.round(parseInt(hex.slice(i, i + 2), 16) * (1 - t) + 255 * t).toString(16).padStart(2, "0"))
    .join("");

/** Path of one ring segment, drawn into a square of side `size` at (x, y). */
function segment(size, x, y, r0, r1, a0, a1) {
  const s = size / 100;
  const at = (r, a) => {
    const t = (a * Math.PI) / 180;
    return `${fmt(x + s * (50 + r * Math.sin(t)))},${fmt(y + s * (50 - r * Math.cos(t)))}`;
  };
  // Pad each edge by half the gap, measured along each arc, so gaps stay
  // the same width from the inner to the outer edge.
  const deg = (r) => ((GAP / 2 / r) * 180) / Math.PI;
  const [o0, o1, i0, i1] = [a0 + deg(r1), a1 - deg(r1), a0 + deg(r0), a1 - deg(r0)];
  const [R0, R1] = [fmt(r0 * s), fmt(r1 * s)];
  return (
    `M${at(r1, o0)}A${R1},${R1} 0 ${o1 - o0 > 180 ? 1 : 0} 1 ${at(r1, o1)}` +
    `L${at(r0, i1)}A${R0},${R0} 0 ${i1 - i0 > 180 ? 1 : 0} 0 ${at(r0, i0)}Z`
  );
}

function ringPaths(ring, size, x, y) {
  return ring.segments
    .map(([a0, a1, color, tint]) => `<path d="${segment(size, x, y, ring.r0, ring.r1, a0, a1)}" fill="${mix(COLORS[color], tint)}"/>`)
    .join("\n  ");
}

const svg = (body, defs = "") =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">\n` +
  (defs ? `  <defs>\n${defs}\n  </defs>\n` : "") +
  `  ${body}\n</svg>\n`;

const gradient = (y1, y2) =>
  `    <linearGradient id="bg" x1="0" y1="${y1}" x2="0" y2="${y2}" gradientUnits="userSpaceOnUse">` +
  `<stop offset="0" stop-color="${BG_TOP}"/><stop offset="1" stop-color="${BG_BOTTOM}"/></linearGradient>`;

/** Icon Composer color string. */
const icColor = (hex) =>
  "srgb:" + [1, 3, 5].map((i) => (parseInt(hex.slice(i, i + 2), 16) / 255).toFixed(5)).join(",") + ",1.00000";

// ---- AppIcon.icon -----------------------------------------------------------
// Icon Composer draws layers on a 1024 canvas that *is* the icon shape: the
// system adds the rounded mask, padding, glass and shadow. One group per ring
// so each ring catches light on its own; the first group is the frontmost.
const doc = join(ICONS, "AppIcon.icon");
rmSync(doc, { recursive: true, force: true });
mkdirSync(join(doc, "Assets"), { recursive: true });
for (const ring of RINGS) {
  writeFileSync(join(doc, "Assets", `${ring.name}.svg`), svg(ringPaths(ring, 1024, 0, 0)));
}
const fill = {
  "linear-gradient": [icColor(BG_TOP), icColor(BG_BOTTOM)],
  orientation: { start: { x: 0.5, y: 0 }, stop: { x: 0.5, y: 1 } },
};
const iconJson = {
  "fill-specializations": [{ value: fill }, { appearance: "dark", value: fill }],
  groups: RINGS.map((ring) => ({
    layers: [{ "image-name": `${ring.name}.svg`, name: ring.name, glass: true }],
    name: ring.name,
    shadow: { kind: "neutral", opacity: 0.5 },
    specular: true,
    translucency: { enabled: true, value: 0.2 },
  })),
  "supported-platforms": { circles: ["watchOS"], squares: "shared" },
};
writeFileSync(join(doc, "icon.json"), JSON.stringify(iconJson, null, 2) + "\n");

// ---- icon.svg (flat, Apple's 1024 grid: 824 body, 100 margin) ---------------
const rings = (size, x, y) => RINGS.map((r) => ringPaths(r, size, x, y)).join("\n  ");
writeFileSync(
  join(ICONS, "icon.svg"),
  svg(
    `<rect x="100" y="100" width="824" height="824" rx="185.4" fill="url(#bg)" filter="url(#shadow)"/>\n` +
      `  <rect x="100.5" y="100.5" width="823" height="823" rx="184.9" fill="none" stroke="url(#edge)"/>\n  ` +
      rings(824, 100, 100),
    gradient(100, 924) +
      `\n    <linearGradient id="edge" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">` +
      `<stop offset="0" stop-color="#fff" stop-opacity=".18"/><stop offset=".5" stop-color="#fff" stop-opacity="0"/></linearGradient>` +
      `\n    <filter id="shadow" x="-10%" y="-10%" width="120%" height="125%">` +
      `<feDropShadow dx="0" dy="10" stdDeviation="10" flood-color="#000" flood-opacity=".3"/></filter>`,
  ),
);

// ---- icon-square.svg (full bleed, for iOS / Android) ------------------------
const sq = process.argv.indexOf("--square");
if (sq !== -1) {
  const out = process.argv[sq + 1];
  mkdirSync(out, { recursive: true });
  writeFileSync(
    join(out, "icon-square.svg"),
    svg(`<rect width="1024" height="1024" fill="url(#bg)"/>\n  ` + rings(1024, 0, 0), gradient(0, 1024)),
  );
}
