# Backpack — Architecture

Status: Phase 3 (Google Drive integration). Sections marked *planned* describe the approved design for
later phases; update them as the code lands.

## Shape

```
backpack/
├── crates/core/      backpack-core: all logic, no Tauri dependency, fully testable
├── src-tauri/        backpack: the thin desktop shell (window, tray, OS integration)
├── ui/               Svelte 5 + TypeScript interface, rendered by WebView2
├── assets/brand/     glyph and working app-icon sources
└── docs/
```

**Rule:** the shell and the interface contain no backup logic. Every decision about files
and Drive lives in `backpack-core`, where it is unit-tested against a fake Drive.

## Engine ↔ interface contract

The engine publishes a `StatusSnapshot` (`crates/core/src/status.rs`) whenever something
visible changes; the interface renders it and nothing else. The TypeScript mirror is
`ui/src/lib/status.ts`. Rust tests pin the JSON shape — change both files together.

User intents flow the other way as `Action`s (`ui/src/lib/actions.ts`), which become Tauri
commands in Phase 3–5.

## Core modules

| Module | Responsibility |
|---|---|
| `auth` | OAuth 2.0 loopback + PKCE + state; refresh; refresh token in Windows Credential Manager |
| `drive` | `DriveApi` trait, `HttpDrive`, retry/backoff, in-memory `FakeDrive` for tests |
| `destination` | Find or create `Backpack / <folder>`; detect trashed/missing; "(2)" naming for a fresh one |
| `store` | SQLite (WAL, FULL sync), migrations by `user_version`; per-item records |
| `relpath` | Paths relative to the chosen root that cannot escape it |
| `scan` | Walks the folder (exclusions, links, placeholders) and reconciles the records: new, modified, renamed/moved (Windows file ID), gone |
| `upload` | Folders, renames/moves, content (multipart ≤ 5 MiB, resumable above), verification, keep-forever, re-upload of copies deleted in Drive |
| `network` | Offline / metered / unmetered, from Windows |
| `engine` | One per folder. Watcher (`notify`), debounced and periodic scans, upload passes (a shared pool of 3, first backups at most 2), pause, waiting states, status snapshots |
| `app` | The flow around the engines: setup steps, sign-in, destination question, adding and stopping folders, settings, pause, start/stop; combines the folders' states into one snapshot; `Details` for Settings |
| `folders` | Which folders may be added: no overlaps, no system drive root, Windows or Program Files folders |
| `logs` | Local log file (`logs/backpack.log`, 1 MiB, 3 old files kept); never tokens |
| `status` | The UI contract |

## One-way by construction *(binding)*

- The `DriveApi` trait (`crates/core/src/drive/mod.rs`) has **no** delete, trash,
  empty-trash or download methods. They cannot be called because they do not exist.
  Its methods: account email, get, list children, find folders/files, create folder,
  upload (new file or new revision), resumable upload session/chunk/status, move/rename,
  keep head revision forever.
- Content is only ever written to Drive file IDs recorded in Backpack's own database, or
  as a new file inside a recorded folder.
- The only metadata changes are: create folder, rename/move a Backpack-created file,
  mark a revision `keepForever`.
- A local delete only marks the record "not present"; the record is kept, so the same
  Drive file is reused if the path comes back.
- Tests assert these invariants against the fake Drive.

## Google sign-in

1. Bind `127.0.0.1:0`; build the authorization URL (scope `drive.file`, PKCE S256, random
   `state`, `access_type=offline`, `prompt=consent`); open the system browser.
2. Accept only the redirect whose `state` matches; ignore stray requests.
3. Exchange the code with the verifier; refuse if `drive.file` was not granted.
4. Save the refresh token in Credential Manager; keep access tokens in memory, refreshed
   60 s before expiry under one lock. `invalid_grant` deletes the token → "Sign in again".

Files: `%APPDATA%\Backpack\google-client.json` (the user's OAuth client, see
`GOOGLE_SETUP.md`) and, from Phase 4, `backpack.sqlite` and logs in the same folder.

## Persistent state

| Table | Holds |
|---|---|
| `backup_sets` | one row per folder: local root, Drive folder ID and name, last backup time, "continue existing" flag, stopped time |
| `entries` | relative path, kind, present, Windows file ID, local size + mtime (+ when it last changed), Drive ID, Drive parent and name, uploaded size + mtime + MD5, create-attempted, failure + since |
| `upload_sessions` | resumable session URI and the file version it is for — survives restarts |
| `skipped` | links, online-only placeholders, unreadable folders, unsupported names |
| `activity` | the last 20 uploads for Settings → Recent |
| `settings` | paused, start-at-sign-in asked, account email |

## Scanning

Full scans at startup, every 30 minutes and on `Rescan` (the shell sends it after wake
from sleep); between them, watcher events are gathered for 1 s and only the changed paths
are scanned. Each observed item is matched, in order, to: the record at the same path
(modified or replaced in place, case-only renames); a record with the same Windows file
ID that left its old path (rename/move, folders carry their contents); a gone record at
the same path (re-created: reuses its Drive copy); otherwise a new record. A folder that
cannot be listed, or a root that vanishes mid-scan, marks nothing gone.

## Uploading one file

1. Only after size and mtime have been unchanged for 3 s; re-checked right before reading.
2. Refuse anything that is no longer a regular local file inside the root (links swapped
   in since the scan are caught by resolving the real path).
3. If it has a Drive copy: deleted/trashed in Drive → forget it and upload anew. Edited in
   Drive (MD5 differs from the last upload) → mark that head revision `keepForever`.
   Same size as last upload and same MD5 → nothing to send.
4. Upload (multipart ≤ 5 MiB; resumable 8 MiB chunks above, session saved before the
   first byte, continued from Drive's committed offset after failures or restarts).
5. Re-stat: changed while read → upload again once settled. Drive's MD5 must equal the
   local MD5; only then is the upload recorded.

Creates are never repeated after a timeout (the first may have succeeded); if a create's
answer was lost, the next attempt adopts the unclaimed item of that name in that Backpack
folder instead of creating a duplicate. Retries use exponential backoff with jitter for
429, 403 rate-limit reasons and 5xx; three uploads run concurrently.

## Interface

- Svelte 5 (runes), no component library. Design tokens in `ui/src/styles/tokens.css`.
- `ui/src/preview.ts` is a **development-only** design preview (`?state=…&view=details`),
  loaded behind `import.meta.env.DEV` and absent from production builds.
- Strict CSP in `src-tauri/tauri.conf.json`; no inline styles in production, so styling
  uses stylesheets and Svelte `style:` directives (CSSOM), never `style="…"` attributes.
- Capabilities (`src-tauri/capabilities/`) grant the window only what it uses.

## Dependencies

Each dependency has a reason in `DECISIONS.md`. Do not add one without recording why.
