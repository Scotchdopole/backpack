# Backpack — Product specification

Backpack is a small Windows desktop utility that keeps a **one-way backup** of one local
folder in Google Drive. It runs quietly in the tray and does exactly that one thing.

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
| Audience | Personal tool; the user creates their own Google Cloud OAuth client |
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
| Folders | One in v1 (data model allows more later) |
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
