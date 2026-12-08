// The thin bridge to the desktop shell. In a plain browser (design review
// with `npm run dev`) the window controls are inert.

import { getCurrentWindow } from "@tauri-apps/api/window";

const inShell = "__TAURI_INTERNALS__" in window;

export function minimizeWindow(): void {
  if (inShell) void getCurrentWindow().minimize();
}

/** Phase 5 turns this into "hide to tray"; until then it closes the app. */
export function closeWindow(): void {
  if (inShell) void getCurrentWindow().close();
}
