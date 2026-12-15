// Every sentence the main window can show for a state, in one place.
// Plain words, no jargon: the user must understand the state at a glance.

import type { BackupState, FolderStatus, StatusSnapshot } from "./status";
import { ago } from "./format";

export type Tone = "ok" | "busy" | "quiet" | "attention";

export interface StateCopy {
  title: string;
  detail: string | null;
  tone: Tone;
}

export function describe(snapshot: StatusSnapshot, now: number): StateCopy {
  const copy = describeState(snapshot, now);
  // With several folders, a problem with one of them names it.
  if (snapshot.subject !== null && copy.tone === "attention") {
    return { title: `${snapshot.subject} needs attention`, detail: `${copy.title}. ${copy.detail ?? ""}`.trim(), tone: "attention" };
  }
  return copy;
}

function describeState(snapshot: StatusSnapshot, now: number): StateCopy {
  const state: BackupState = snapshot.state;
  const count = snapshot.folders.length;
  const since = snapshot.lastBackupAt === null ? null : ago(snapshot.lastBackupAt, now);
  const last =
    since === null ? null : count > 1 ? `${count} folders · last backup ${since}` : `Last backup ${since}`;

  switch (state.kind) {
    case "setup":
      switch (state.step) {
        case "chooseFolder":
          return {
            title: "Back up a folder to Google Drive",
            detail: "Backpack copies a folder to your Drive and keeps the copy current. Nothing is ever deleted from Drive.",
            tone: "quiet",
          };
        case "connectDrive":
          return {
            title: "Connect Google Drive",
            detail: "Backpack can only see the files it creates. The rest of your Drive stays out of reach.",
            tone: "quiet",
          };
        case "startAtLogin":
          return {
            title: "Start Backpack when you sign in?",
            detail: "Backups happen only while Backpack is running. You can change this later in settings.",
            tone: "quiet",
          };
      }
    case "connecting":
      return {
        title: "Waiting for Google sign-in",
        detail: "Your browser opened Google’s sign-in page. Come back here when you’re done.",
        tone: "busy",
      };
    case "confirmDestination":
      return {
        title: "A backup is already in Drive",
        detail: "This destination holds files from an earlier backup. Continue it to skip what’s already there, or start a new one beside it. Nothing in Drive is deleted either way.",
        tone: "quiet",
      };
    case "initialBackup":
      return { title: "Backing up for the first time", detail: "You can close this window. Backpack keeps working.", tone: "busy" };
    case "backingUp": {
      const left = snapshot.progress ? snapshot.progress.filesTotal - snapshot.progress.filesDone : 0;
      return {
        title: left === 1 ? "Backing up 1 file" : `Backing up ${left.toLocaleString("en-US")} files`,
        detail: last,
        tone: "busy",
      };
    }
    case "upToDate":
      return { title: "Up to date", detail: last, tone: "ok" };
    case "paused":
      return { title: "Paused", detail: "Changes are noticed and upload when you resume.", tone: "quiet" };
    case "waitingForConnection":
      return { title: "Waiting for a connection", detail: "Backup continues on its own when you’re back online.", tone: "quiet" };
    case "waitingForUnmetered":
      return {
        title: "Waiting for an unmetered connection",
        detail: "This network is metered, so uploads wait for regular Wi-Fi or a cable.",
        tone: "quiet",
      };
    case "folderNotFound":
      return {
        title: "Folder not found",
        detail: "The folder may be on a drive that isn’t connected. Backup resumes when it’s back. Nothing in Drive changes.",
        tone: "attention",
      };
    case "needsAttention":
      switch (state.reason.kind) {
        case "signInAgain":
          return { title: "Sign in to Google again", detail: "Google ended Backpack’s access. Backup resumes after you sign in.", tone: "attention" };
        case "driveFull":
          return { title: "Google Drive is full", detail: "Free up space or add storage in Google Drive. Backup resumes on its own.", tone: "attention" };
        case "destinationTrashed":
          return {
            title: "Your backup folder is in Drive’s trash",
            detail: "Restore it in Google Drive to continue, or start a new backup folder.",
            tone: "attention",
          };
        case "destinationMissing":
          return {
            title: "Your backup folder is gone from Drive",
            detail: "It may have been deleted forever. Start a new backup folder to keep backing up.",
            tone: "attention",
          };
        case "unreadableFiles": {
          const n = state.reason.count;
          return {
            title: n === 1 ? "1 file couldn’t be read" : `${n.toLocaleString("en-US")} files couldn’t be read`,
            detail: "Another app may be using them. Everything else is backed up.",
            tone: "attention",
          };
        }
      }
  }
}

/** One folder's dot, and the short note its row shows (only when there is one). */
export function folderLine(folder: FolderStatus): { tone: Tone; note: string | null } {
  switch (folder.state.kind) {
    case "upToDate":
      return { tone: "ok", note: null };
    case "initialBackup":
    case "backingUp": {
      const left = folder.progress ? folder.progress.filesTotal - folder.progress.filesDone : 0;
      return { tone: "busy", note: left > 0 ? `${left.toLocaleString("en-US")} left` : null };
    }
    case "connecting":
    case "setup":
    case "confirmDestination":
      return { tone: "busy", note: "Setting up" };
    case "folderNotFound":
      return { tone: "attention", note: "Not found" };
    case "needsAttention":
      return { tone: "attention", note: "Needs attention" };
    default:
      return { tone: "quiet", note: null };
  }
}

/** What went wrong with an action, from the shell's error code. */
export function errorText(code: string): string {
  switch (code) {
    case "notAFolder":
      return "That isn’t a folder. Choose a folder to back up.";
    case "overlaps":
      return "That folder is inside, or contains, a folder you already back up. Its files are backed up once already.";
    case "systemFolder":
      return "That folder belongs to Windows or to installed programs. Choose one of your own folders.";
    case "googleClientMissing":
      return "Backpack isn’t set up for Google yet: google-client.json is missing from %APPDATA%\\Backpack.";
    case "signInDenied":
      return "Google Drive access wasn’t allowed. Try again and keep the Drive permission ticked.";
    case "signInTimedOut":
      return "Sign-in took too long. Try again.";
    case "browser":
      return "Your browser couldn’t be opened.";
    case "offline":
      return "Couldn’t reach Google. Check your connection and try again.";
    default:
      return "Something went wrong. Details are in the log.";
  }
}

/** Why a file is listed under Needs attention, from its reason code. */
export function issueText(code: string): string {
  switch (code) {
    case "link":
      return "A link to another place, skipped";
    case "online-only":
      return "Online-only, not on this PC";
    case "unreadable":
      return "Can’t be read. Another app may be using it";
    case "unsupported-name":
      return "Its name isn’t supported";
    case "changing":
      return "Keeps changing, waiting for a quiet moment";
    case "verification":
      return "Upload couldn’t be verified, retrying";
    default:
      return "Google Drive didn’t accept it, retrying";
  }
}
