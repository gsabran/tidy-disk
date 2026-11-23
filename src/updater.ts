import { ask, message } from "@tauri-apps/plugin-dialog";
import { relaunch } from "@tauri-apps/plugin-process";
import { check } from "@tauri-apps/plugin-updater";

let busy = false;

/**
 * Look for a newer release and offer to install it. A background check
 * (on launch) stays silent unless an update exists; a manual check from the
 * menu also reports "up to date" and errors.
 */
export async function checkForUpdates({ manual }: { manual: boolean }) {
  if (busy) return;
  busy = true;
  try {
    const update = await check();
    if (!update) {
      if (manual) {
        await message("You're running the latest version of Disk Usage Explorer.", {
          title: "No Updates Available",
        });
      }
      return;
    }
    const notes = update.body?.trim() ? `\n\n${update.body.trim()}` : "";
    const install = await ask(
      `Disk Usage Explorer ${update.version} is available (you have ${update.currentVersion}).${notes}\n\nInstall it now? The app will restart.`,
      { title: "Update Available", okLabel: "Install and Restart", cancelLabel: "Later" },
    );
    if (!install) return;
    await update.downloadAndInstall();
    await relaunch();
  } catch (e) {
    if (manual) {
      await message(`Couldn't check for updates: ${e}`, { title: "Update Error", kind: "error" });
    } else {
      console.warn("update check failed", e);
    }
  } finally {
    busy = false;
  }
}
