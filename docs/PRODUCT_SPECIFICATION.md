# Backpack — Product specification

Backpack is a small Windows desktop utility that keeps a **one-way backup** of local
folders in Google Drive. It runs quietly in the tray and does exactly that one thing.

This document records the requirements agreed in the Phase 1 discovery (December 2026).
Anything not written here is not a requirement; ask before adding it.

## The one rule: one-way, never destructive

Local folder → Google Drive. Google Drive is a backup destination, never a sync partner.

- New local files and folders are uploaded; the folder structure is reproduced (empty folders too).
- Modified local files are uploaded as a **new version of the same Drive file**.
- Local deletions **never** delete, trash or change anything in Drive.
- Nothing is ever downloaded. Changes made in Drive never reach the computer.
- No destructive remote operation exists in the code (see `ARCHITECTURE.md`, "One-way by construction").
- When in doubt about existing remote data: preserve it, and ask the user.

## Platform and shell

| Topic | Decision |
|---|---|
| Operating system | Windows 11 only (Windows 10 not targeted) |
| Framework | Tauri 2 (Rust), Svelte UI |
| Window | Compact, fixed 420×560, custom title bar |
| Closing the window | Hides to the tray; quitting is from the tray menu (Phase 5) |
| Start at login | Asked once during setup; changeable in Settings |
| Instances | Single instance; launching again opens the window |
| Audience | Anyone; release builds carry the project's Google client, a `google-client.json` in `%APPDATA%\Backpack` takes precedence |
| Language | English |
| Updates | No auto-updater in v1 |

## Google Drive

| Topic | Decision |
|---|---|
| Scope | `drive.file` only — Backpack sees only files it created |
| Location | My Drive only (no Shared Drives) |
| Destination | `My Drive / Backpack / <local folder name>`, tracked by Drive ID (survives renames/moves in Drive) |
| Existing destination found, local records missing | **Ask the user**: continue it (match by path + MD5, skip identical) or start a new one |
| Destination moved to Drive's trash | Stop and ask: restore it in Drive, or start a new backup folder |
| Changing the local folder later | Allowed; the old backup stays untouched in Drive |
| Conversion | Never; byte-for-byte uploads |

## File behaviour

| Situation | Behaviour |
|---|---|
| Local file modified | New revision of the same Drive file (Drive's default history: 30 days / 100 revisions) |
| Drive copy was edited in Drive, then the local file changes | Mark the Drive-edited revision **keep forever**, then upload the local version as a new revision |
| Drive copy deleted by the user in Drive, local file still exists | Upload it again |
| Local rename or move (inside the folder) | Rename/move the existing Drive file (keeps history, no re-upload) |
| Local delete | Nothing happens remotely; a local record is kept so an identical file reappearing is not re-uploaded |
| Case-only rename | Renames the Drive copy |
| Symbolic links, junctions | Skipped, listed in Settings → Needs attention |
| `.lnk` shortcuts | Backed up as ordinary files |
| Hidden files | Backed up |
| OneDrive online-only placeholders | Skipped (reading would download them), listed in Needs attention |
| Locked files | Retried; listed as unreadable if they stay locked |
| Files that never stop changing | Retried; listed after one hour without a stable moment |
| Size limit | None; large files use resumable uploads |
| Exclusions | Built-in only: `~$*`, `*.tmp`, `Thumbs.db`, `desktop.ini`, `*.crdownload`, `*.part`, `$RECYCLE.BIN`, `System Volume Information` |

A file is uploaded only after its size and modification time have been stable for a few
seconds; after upload it is re-checked (unchanged during upload, MD5 matches Drive's).

## Runtime behaviour

| Topic | Decision |
|---|---|
| Pause | Until resumed. Changes are still detected while paused. An upload in progress stops and later resumes from where it stopped. |
| Offline | Not an error: "Waiting for a connection", retries with backoff |
| Metered network | Uploads wait for an unmetered connection |
| Local folder missing | "Folder not found"; wait. Never interpreted as deletion. |
| Notifications | Only problems needing the user: sign-in expired, Drive full, persistently unreadable files |
| Speed | No limit; a few concurrent uploads; respects Google's rate limits |
| Folders | Several (see "Several folders") |
| Reconciliation scans | At startup, after wake from sleep, every 30 minutes |
| Disconnecting Google | Stops backup, removes the stored token, Drive untouched |
| Logs | Local, rotated, no tokens; file paths allowed |

## Interface

- Dark only. Backpack's own quiet identity (Geist type, warm near-black ground, one sage
  accent for state, terracotta only for errors) inside Windows 11 window behaviour.
- Main window: one status, optional progress line, From/To, at most two actions.
- Settings view: Backup (from/to, change folder, open in Drive), Needs attention (only when
  not empty), Recent (last 20 files), Start at sign-in, Google account, About.
- Tray: monochrome Backpack glyph with a badge for backing up / paused / error.
- States: setup (3 steps), connecting, confirm existing destination, first backup, backing up,
  up to date, paused, waiting for connection, waiting for unmetered, folder not found, needs
  attention (sign in again, Drive full, backup folder in trash, unreadable files).

Full design system: `DESIGN.md`.

## Several folders (Phase 8, approved 15 December 2026)

This section replaces "Folders: One in v1" above.

**Rules**

| Topic | Decision |
|---|---|
| Number of folders | Any; no hard limit (the list scrolls after about five rows) |
| Destination | Each folder goes to `My Drive / Backpack / <folder name>`, tracked by Drive ID as today |
| Same folder name twice | The later one gets the drive letter: `Backpack › Photos (D)`; on the same drive, the parent folder's name: `Photos (Home)`; failing that a number: `Photos (2)` |
| Drive folder names | Never renamed automatically (stopping `Photos` leaves `Photos (D)` as it is) |
| Whole drives | Allowed for drives other than the system drive, named `D drive`; the system drive's root, the Windows folder and the Program Files folders are refused |
| Network and mapped drives | Allowed; checked by the periodic scans (change notifications there are unreliable) |
| Added while paused | Added, and paused with the rest |
| Re-adding a stopped folder | Continues its Drive backup without asking when its local records still exist |
| The folder itself renamed or moved locally | Folder not found, as today |
| Overlapping folders | Refused: a folder inside, or containing, a folder already backed up cannot be added |
| Existing destination found | Same question as setup: continue it, or start a new one |
| Stopping a folder | Asks to confirm; the Drive copy is never touched; its local records are kept |
| Pause | One pause for all folders |
| Uploads | All folders share the existing small pool of concurrent uploads and the rate limits. Changes in folders already backed up go before a new folder's first backup |
| First run | Setup still asks for one folder; more are added later |
| Updating from 0.1.0 | The existing folder becomes the first in the list; nothing is uploaded again |
| A folder's problem | Stays with that folder (e.g. Folder not found); the others keep backing up |
| Disconnecting Google | Stops every folder; Drive untouched |
| Notifications | Name the folder ("Photos: folder not found"); several at once become one: "2 folders need attention" |

**Main window**
- Last backup: the oldest of the folders' times. Progress: one combined bar; busy rows say "12 left".
- Folders are listed in the order they were added. Account-wide problems (sign in again,
  Drive full) show once at the top, not on every row. The tray menu is unchanged.
- One folder: unchanged, plus a quiet "Add folder" link below From/To.
- Several folders: one combined status at the top ("Up to date · 3 folders"; a problem names
  its folder), then one hairline row per folder: path, state dot, short note only when there
  is one ("12 left", "Not found"). "Add folder" below the list. One Pause button.
- Each row has a ⋯ menu (also on right-click): Open in Drive, Open folder, Stop backing up.

**Settings**, split in two tabs under the title bar; the gear always opens Backup.
- **Backup:** Folders (path, its Drive location underneath, ⋯ menu; "Add folder" below),
  Needs attention (only when not empty; each file names its folder), Recent (second line
  starts with the folder name). With one folder: From/To with Change folder, Open in Drive
  and Add folder, as today.
- **App:** Start at sign-in, Google account (Disconnect), About (version, Open logs folder,
  links to the privacy policy and the source code).
- The combined state for the tray and the window: needs attention › folder not found ›
  backing up › waiting › paused › up to date.
