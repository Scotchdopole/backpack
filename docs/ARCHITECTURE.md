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
| `auth` *(exists)* | OAuth 2.0 loopback + PKCE + state; refresh; refresh token in Windows Credential Manager |
| `drive` *(exists: metadata)* | `DriveApi` trait, `HttpDrive`, retry/backoff, in-memory `FakeDrive` for tests. Uploads arrive in Phase 4. |
| `destination` *(exists)* | Find or create `Backpack / <folder>`; detect trashed/missing; "(2)" naming for a fresh one |
| `store` *(exists: backup set)* | SQLite (WAL, FULL sync), migrations by `user_version` |
| `config` | Non-secret settings (start at login) |
| `scan` | Initial and periodic reconciliation scans (size + mtime first, MD5 only when needed) |
| `watch` | `notify` events → hints for the scanner; overflow triggers a full scan |
| `plan` | Pure functions: local change + stored record → action. One-way rules live here. |
| `upload` | Workers: stability check, MD5 while streaming, post-upload verification |
| `engine` | Orchestration, state machine, pause, network conditions, snapshots |
| `status` | The UI contract *(exists)* |

## One-way by construction *(binding)*

- The `DriveApi` trait (`crates/core/src/drive/mod.rs`) has **no** delete, trash,
  empty-trash or download methods. They cannot be called because they do not exist.
  Phase 3 methods: account email, get, list children, find folders, create folder.
- Content is only ever written to Drive file IDs recorded in Backpack's own database.
- The only metadata changes are: create folder, rename/move a Backpack-created file,
  mark a revision `keepForever`.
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
| `backup_sets` | local root, Drive folder ID |
| `entries` | relative path, kind, Drive ID, size, mtime, Windows file ID, local MD5, last uploaded MD5, state |
| `upload_sessions` | resumable session URI, bytes confirmed — survives restarts |
| `issues` | path, kind, since |
| `activity` | recent uploads for Settings → Recent |

## Uploading one file *(planned)*

1. Wait until size and mtime have been unchanged for ~3 s.
2. If the entry has a Drive ID, read the remote MD5. If it differs from the last uploaded
   MD5, mark the current head revision `keepForever` (Drive-edited copy preserved).
3. Stream the file (multipart ≤ 5 MB, resumable 8 MiB chunks above), hashing as it goes.
4. Re-stat the file; if it changed during upload, abandon and requeue.
5. Compare Drive's returned MD5 with the local hash; record the result.

Renames are matched by Windows file ID, then size + MD5. Retries use exponential backoff
with jitter for 429, 403 rate-limit reasons and 5xx; three uploads run concurrently.

## Interface

- Svelte 5 (runes), no component library. Design tokens in `ui/src/styles/tokens.css`.
- `ui/src/preview.ts` is a **development-only** design preview (`?state=…&view=details`),
  loaded behind `import.meta.env.DEV` and absent from production builds.
- Strict CSP in `src-tauri/tauri.conf.json`; no inline styles in production, so styling
  uses stylesheets and Svelte `style:` directives (CSSOM), never `style="…"` attributes.
- Capabilities (`src-tauri/capabilities/`) grant the window only what it uses.

## Dependencies

Each dependency has a reason in `DECISIONS.md`. Do not add one without recording why.
