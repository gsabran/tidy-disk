# Disk Usage Explorer

A fast, DaisyDisk-inspired disk usage analyzer for macOS, built with **Tauri 2**, **Rust**, and **React**.

## Features

- **Fast parallel scanning** — a dedicated Rust crate (`crates/disk-scanner`) walks the filesystem with rayon across all cores (~140k entries/sec, 1.4M files in ~10s). Sizes are *allocated on-disk* bytes, hard links are counted once, and other mounted volumes are not crossed.
- **Sunburst visualization** — an interactive multi-ring chart showing where space goes. Hue follows the angle around the wheel; deeper rings get lighter. Small entries are folded into gray "smaller objects" arcs.
- **Drill down / up** — click a segment to make it the center; click the center (or a breadcrumb) to go back up.
- **Cleanup** — right-click any segment: Show in Finder, Open in Terminal, or Move to Trash (with confirmation; sizes update immediately). Deletions go to the Trash, never `rm -rf`.
- **Live scan progress** — files/folders/bytes counted in real time, cancellable.

## Architecture

```
crates/disk-scanner   Pure-Rust scanning engine (rayon, no Tauri deps)
  ├── scan.rs         Parallel walk, hardlink dedup, progress atomics, cancellation
  └── tree.rs         Flat arena FileTree + depth-limited "subtree" views for the UI
src-tauri             Tauri shell: commands, events, trash/reveal/terminal, sysinfo volumes
src/                  React + TypeScript + Vite frontend
  ├── sunburst/       Angle-proportional layout + SVG rendering (d3-shape arcs)
  └── components/     Picker, scanning, explorer, sidebar, context menu, dialogs
```

The full scan tree (millions of nodes) lives in Rust memory. The frontend only ever receives a trimmed view: depth ≤ 6, children below ~0.2% of the visible root folded into one aggregated entry — so payloads stay a few hundred KB even for a whole-disk scan.

## Development

```sh
pnpm install
pnpm tauri dev
```

## Build

```sh
pnpm tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

Updater artifacts need the release signing key, so local builds turn them off.
Every merge to `main` ships a signed, notarized release with the next patch
number, which installed copies pick up as an update; see
[docs/RELEASING.md](docs/RELEASING.md).

## App icon

`src-tauri/icons/AppIcon.icon` is an Icon Composer document: macOS 26 and
later show it as a Liquid Glass icon, compiled by the bundler with `actool`
(Xcode 26+). Older macOS falls back to `icon.icns`. Both come from
[`scripts/icon.mjs`](scripts/icon.mjs); edit the colors or rings there, then
follow the steps at the top of that file to regenerate every size.

## Tests / bench

```sh
cargo test --workspace
cargo run --release -p disk-scanner --example bench -- ~/Library
```

## Accuracy semantics

- **Symlinks are never followed** — they count as the few bytes of the link itself.
- **Hard links are counted once** (files with `nlink > 1` are deduped by `(device, inode)`), so pnpm's hard-linked `node_modules` stores aren't multiplied per project.
- **Directory aliases are visited once.** macOS exposes the same directory through several paths — APFS firmlinks (`/Users` ≡ `/System/Volumes/Data/Users`) and mount aliases like `/Volumes/Macintosh HD` ≡ `/`. Every visited directory is recorded by `(device, inode)`; the first path wins and aliases are skipped. Without this, scanning `/` counts all user data twice (~2× the disk size).
- **Other volumes are not crossed** (different `st_dev` than the scan root), so external disks under `/Volumes` and Preboot/VM/Update don't leak into a boot-disk scan.
- Totals are *allocated logical* bytes (`st_blocks × 512`). APFS **clone files** (e.g. `cp -c`, Conductor workspace copies) share physical blocks but each report their full size, so a scan can legitimately sum to more than `df`'s physical usage — DaisyDisk and `du` behave the same way.

## Remote scanning (SSH)

Add a host with "Add Remote Host…" in the picker; it then appears as a
regular volume card ("Entire disk") that scans like a local disk. The app
copies the bundled `disk-agent` binary (built from `crates/disk-agent`,
which reuses the same `disk-scanner` crate) to the remote over `scp`, runs
it in `serve` mode through the ssh pipe, and speaks a newline-delimited
JSON protocol. The scanned tree stays in the agent's memory on the remote —
only trimmed views, search results, and progress cross the wire, so it
behaves exactly like a local scan (live progress, drill-down, search).

Supported remotes: **macOS** (arm64/Intel), **Linux** (x86_64/aarch64,
static musl — any distro), **Windows** (x86_64). Copy-on-write clone
detection works on macOS remotes (APFS clonefile) and Linux remotes with
reflink filesystems (XFS/btrfs), so redundant copies render translucent and
"count once" shrinking applies. Local-only actions (Trash, Finder,
Terminal, live watching) are disabled for remote sessions.

Build the agent binaries once before bundling:

```sh
brew install mingw-w64          # Windows target only; Linux/macOS need nothing
./scripts/build-agents.sh       # → src-tauri/resources/agent/
```

SSH access must be non-interactive (key-based; `BatchMode=yes` is used).
Scanning a remote Mac's system paths requires Full Disk Access for its
`sshd` (System Settings → Privacy & Security), otherwise protected
directories are skipped and counted as errors.

## Notes

- Grant **Full Disk Access** (System Settings → Privacy & Security) for complete scans; unreadable items are skipped and counted.
