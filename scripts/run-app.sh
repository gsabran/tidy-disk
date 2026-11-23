#!/bin/bash
# Build everything needed (remote agents if missing, then the app bundle)
# and run the built app in the foreground: this command lives as long as
# the app does — quitting the app ends it, and stopping/killing it
# (Ctrl+C, SIGTERM) quits the app.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ ! -f src-tauri/resources/agent/disk-agent-x86_64-linux ]; then
  echo "== remote agents missing; building them first"
  ./scripts/build-agents.sh || echo "!! agent build failed — remote scanning will be unavailable"
fi

# Only the .app is needed to run; skip the DMG (slower, and its
# bundle_dmg.sh step fails whenever a stale "Disk Usage Explorer" volume is
# still mounted). Updater artifacts need the release signing key, which
# local builds don't have, so they are switched off here. Releases are built
# by .github/workflows/release.yml (see docs/RELEASING.md).
pnpm tauri build --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}'

# Run the app binary directly (not `open`) so the process stays attached.
exec "target/release/bundle/macos/Disk Usage Explorer.app/Contents/MacOS/disk-usage-explorer"
