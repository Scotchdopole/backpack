// Mirror of `crates/core/src/status.rs`. Change both together; the Rust
// tests pin the JSON shape.

export type SetupStep = "chooseFolder" | "connectDrive" | "startAtLogin";

export type Attention =
  | { kind: "signInAgain" }
  | { kind: "driveFull" }
  | { kind: "destinationTrashed" }
  | { kind: "destinationMissing" }
  | { kind: "unreadableFiles"; count: number };

export type BackupState =
  | { kind: "setup"; step: SetupStep }
  | { kind: "connecting" }
  | { kind: "confirmDestination" }
  | { kind: "initialBackup" }
  | { kind: "backingUp" }
  | { kind: "upToDate" }
  | { kind: "paused" }
  | { kind: "waitingForConnection" }
  | { kind: "waitingForUnmetered" }
  | { kind: "folderNotFound" }
  | { kind: "needsAttention"; reason: Attention };

export interface Progress {
  filesDone: number;
  filesTotal: number;
  bytesDone: number;
  bytesTotal: number;
}

export interface StatusSnapshot {
  state: BackupState;
  progress: Progress | null;
  lastBackupAt: number | null;
  localFolder: string | null;
  destination: string | null;
}

/** Settings-view data (`crates/core/src/app.rs` → `Details`). */
export interface Details {
  account: string | null;
  startAtLogin: boolean;
  version: string;
  /** `reason` is a code; `copy.ts` turns it into words. */
  issues: { path: string; reason: string }[];
  recent: { name: string; folder: string; at: number }[];
}
