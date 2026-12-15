// Design preview — development builds only (imported behind
// `import.meta.env.DEV`, so it never ships). Open any state directly:
//   http://localhost:1420/?state=upToDate
//   http://localhost:1420/?state=initialBackup&view=details
//   http://localhost:1420/?state=upToDate&folders=3   (several folders)
// and click through setup and pause/resume as the real app will behave.

import type { Action, FolderAction } from "./lib/actions";
import type { Backend } from "./lib/shell";
import type { BackupState, Details, FolderStatus, StatusSnapshot } from "./lib/status";

const minute = 60_000;
const folder = String.raw`D:\Documents`;
const destination = "Backpack › Documents";

const states: Record<string, BackupState> = {
  chooseFolder: { kind: "setup", step: "chooseFolder" },
  connectDrive: { kind: "setup", step: "connectDrive" },
  startAtLogin: { kind: "setup", step: "startAtLogin" },
  connecting: { kind: "connecting" },
  confirmDestination: { kind: "confirmDestination" },
  initialBackup: { kind: "initialBackup" },
  backingUp: { kind: "backingUp" },
  upToDate: { kind: "upToDate" },
  paused: { kind: "paused" },
  waitingForConnection: { kind: "waitingForConnection" },
  waitingForUnmetered: { kind: "waitingForUnmetered" },
  folderNotFound: { kind: "folderNotFound" },
  signInAgain: { kind: "needsAttention", reason: { kind: "signInAgain" } },
  driveFull: { kind: "needsAttention", reason: { kind: "driveFull" } },
  destinationTrashed: { kind: "needsAttention", reason: { kind: "destinationTrashed" } },
  destinationMissing: { kind: "needsAttention", reason: { kind: "destinationMissing" } },
  unreadableFiles: { kind: "needsAttention", reason: { kind: "unreadableFiles", count: 2 } },
};

/** Extra folders for `&folders=2` or `3`: Photos, then Projects. */
const more: FolderStatus[] = [
  { id: 2, name: "Photos", localFolder: String.raw`E:\Photos`, destination: "Backpack › Photos", state: { kind: "upToDate" }, progress: null },
  {
    id: 3,
    name: "Projects",
    localFolder: String.raw`C:\Users\you\Projects`,
    destination: "Backpack › Projects",
    state: { kind: "backingUp" },
    progress: { filesDone: 3, filesTotal: 15, bytesDone: 2 * 1024 ** 2, bytesTotal: 9 * 1024 ** 2 },
  },
];

let folderCount = 1;

export function snapshotFor(state: BackupState): StatusSnapshot {
  const configured = state.kind !== "setup" || state.step === "startAtLogin";
  const hasFolder = state.kind !== "setup" || state.step !== "chooseFolder";
  const progress =
    state.kind === "initialBackup"
      ? { filesDone: 1204, filesTotal: 1673, bytesDone: 3.1 * 1024 ** 3, bytesTotal: 8.4 * 1024 ** 3 }
      : state.kind === "backingUp"
        ? { filesDone: 2, filesTotal: 5, bytesDone: 48 * 1024 ** 2, bytesTotal: 131 * 1024 ** 2 }
        : null;
  const first: FolderStatus = { id: 1, name: "Documents", localFolder: folder, destination, state, progress };
  const others = more.slice(0, folderCount - 1).map((other, index) =>
    // A problem shows on the second folder, so the row and the title can be seen naming it.
    state.kind === "folderNotFound" || state.kind === "needsAttention"
      ? { ...other, state: index === 0 ? state : other.state }
      : state.kind === "paused"
        ? { ...other, state, progress: null }
        : other,
  );
  const several = others.length > 0 && hasFolder && configured;
  const problemOnOne = several && (state.kind === "folderNotFound" || (state.kind === "needsAttention" && state.reason.kind === "unreadableFiles"));
  const folders = hasFolder ? [problemOnOne ? { ...first, state: { kind: "upToDate" } as BackupState, progress: null } : first, ...(several ? others : [])] : [];
  return {
    state,
    progress,
    lastBackupAt: state.kind === "initialBackup" || state.kind === "setup" ? null : Date.now() - 2 * minute,
    localFolder: hasFolder && !several ? folder : null,
    destination: configured && state.kind !== "connecting" && !several ? destination : null,
    folders,
    subject: problemOnOne ? more[0].name : null,
  };
}

export const previewDetails: Details = {
  account: "you@gmail.com",
  startAtLogin: true,
  version: "0.1.0",
  issues: [
    { path: String.raw`Finance\2026\ledger.xlsx`, reason: "unreadable", folder: "Documents" },
    { path: String.raw`Mail\archive.pst`, reason: "unreadable", folder: "Documents" },
  ],
  recent: [
    { name: "Quarterly report.docx", folder: String.raw`Work\Reports`, at: Date.now() - 2 * minute },
    { name: "IMG_2041.HEIC", folder: String.raw`Photos\2026\December`, at: Date.now() - 14 * minute },
    { name: "IMG_2040.HEIC", folder: String.raw`Photos\2026\December`, at: Date.now() - 14 * minute },
    { name: "notes.md", folder: "Notes", at: Date.now() - 3 * 60 * minute },
    { name: "Lease agreement.pdf", folder: "Home", at: Date.now() - 26 * 60 * minute },
  ],
};

export function initialPreview(search: string): { snapshot: StatusSnapshot; view: "main" | "details" } {
  const params = new URLSearchParams(search);
  const state = states[params.get("state") ?? ""] ?? states.chooseFolder;
  folderCount = Math.min(Math.max(Number(params.get("folders") ?? 1), 1), 3);
  return { snapshot: snapshotFor(state), view: params.get("view") === "details" ? "details" : "main" };
}

/** A stand-in backend that walks through the states the way the app does. */
export function previewBackend(initial: StatusSnapshot): Backend {
  let current = initial;
  const listeners = new Set<(snapshot: StatusSnapshot) => void>();
  return {
    status: async () => current,
    subscribe(update) {
      listeners.add(update);
      return () => listeners.delete(update);
    },
    async act(action: Action) {
      const next = previewNext(current.state, action);
      if (next) {
        current = snapshotFor(next);
        listeners.forEach((update) => update(current));
      }
      return null;
    },
    async folderAct(_id: number, action: FolderAction) {
      if (action === "stop" && folderCount > 1) {
        folderCount -= 1;
        current = snapshotFor(current.state);
        listeners.forEach((update) => update(current));
      }
      return null;
    },
    details: async () => previewDetails,
    setStartAtLogin: async (enabled) => {
      previewDetails.startAtLogin = enabled;
      return null;
    },
  };
}

/** How the real app moves between states, so the preview can be clicked through. */
function previewNext(current: BackupState, action: Action): BackupState | null {
  switch (action) {
    case "chooseFolder":
      return current.kind === "setup" ? states.connectDrive : null;
    case "addFolder":
      folderCount = Math.min(folderCount + 1, 3);
      return current;
    case "connectGoogle":
      return states.connecting;
    case "cancelConnect":
      return states.connectDrive;
    case "enableStartAtLogin":
    case "skipStartAtLogin":
    case "continueExistingBackup":
    case "startNewBackup":
      return states.initialBackup;
    case "pause":
      return states.paused;
    case "resume":
      return current.kind === "paused" ? states.upToDate : null;
    default:
      return null;
  }
}
