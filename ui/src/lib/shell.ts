// The bridge to the desktop shell: window controls and the backend the
// interface talks to. In a plain browser (design review with `npm run dev`)
// the window controls are inert and `preview.ts` stands in for the backend.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { Action, FolderAction } from "./actions";
import type { Details, StatusSnapshot } from "./status";

export const inShell = "__TAURI_INTERNALS__" in window;

export function minimizeWindow(): void {
  if (inShell) void getCurrentWindow().minimize();
}

/** The shell keeps Backpack running in the tray; closing only hides the window. */
export function closeWindow(): void {
  if (inShell) void getCurrentWindow().close();
}

/** Everything the interface asks of Backpack. */
export interface Backend {
  status(): Promise<StatusSnapshot>;
  /** Calls `update` with every new status; returns a function that stops it. */
  subscribe(update: (snapshot: StatusSnapshot) => void): () => void;
  /** Resolves to an error code (see `copy.ts`), or null when it went fine. */
  act(action: Action): Promise<string | null>;
  /** The same, for one folder. */
  folderAct(id: number, action: FolderAction): Promise<string | null>;
  details(): Promise<Details>;
  setStartAtLogin(enabled: boolean): Promise<string | null>;
}

function errorCode(error: unknown): string {
  return typeof error === "string" ? error : "failed";
}

export const shellBackend: Backend = {
  status: () => invoke<StatusSnapshot>("status"),
  subscribe(update) {
    const stop = listen<StatusSnapshot>("status", (event) => update(event.payload));
    return () => void stop.then((unlisten) => unlisten());
  },
  act: (action) => invoke("act", { action }).then(() => null, errorCode),
  folderAct: (id, action) => invoke("folder_act", { id, action }).then(() => null, errorCode),
  details: () => invoke<Details>("details"),
  setStartAtLogin: (enabled) => invoke("set_start_at_login", { enabled }).then(() => null, errorCode),
};
