# Development roadmap

Each phase ends with a review and the user's explicit approval before the next starts.

## Phase 1 — Discovery and planning ✅
Requirements interview, stack, architecture, design direction, roadmap.

## Phase 2 — Foundation ✅
- Git repository, `.gitignore`.
- Cargo workspace: `backpack-core` (status contract + tests) and the Tauri shell.
- Svelte UI with the design system and every state screen against preview data.
- Custom title bar, fixed 420×560 dark window, strict CSP, minimal capabilities.
- Documentation and `CLAUDE.md`.

## Phase 3 — Google Drive integration ✅
Delivered as tested library code plus a developer example (`connect_google`); the app's
buttons are wired to it in Phase 5.
- `docs/GOOGLE_SETUP.md`: Cloud project, OAuth desktop client, publish to Production.
- OAuth loopback + PKCE; Credential Manager storage; refresh.
- `DriveApi` trait + `HttpDrive` (no destructive methods); fake Drive for tests.
- Destination creation (`Backpack / <folder>`), adoption prompt, trashed/missing detection.
- SQLite store started with the backup set.

## Phase 4 — Backup engine ✅
Delivered as tested library code plus a developer example (`backup_check`); the app
starts the engine in Phase 5.
- SQLite store and migrations; scanner; watcher; upload passes.
- Stability check, MD5 verification, resumable uploads persisted across restarts.
- Renames via file ID; keep-forever on Drive-edited copies; exclusions; skipped items.
- Backoff, rate limits, offline and metered handling; periodic scans; `Rescan` for wake.
- Continuing an existing destination (identical files linked, others uploaded beside).

## Phase 5 — UI integration ✅
- Wire snapshots and actions through Tauri commands/events (`app` controller in the core).
- Tray (glyph + badges, Open / Pause / Quit), hide-to-tray on close, single instance.
- Start-at-login (`--hidden`), notifications for problems, Settings actions.
- Rescan after wake from sleep; local rotated logs.
- Visual refinement in the real window.

## Phase 6 — Testing and hardening ✅
- The 12 required one-way safety tests (`one_way_tests.rs`), whole engine, fake Drive.
- Large trees (`hardening_tests.rs`; timing run with 10,000 files), partial indexes.
- Security review: request URLs kept out of logs; Backpack's data folder never backed up.

## Phase 7 — Packaging and release
Per-user NSIS installer (`scripts/release.ps1`, Google client built in), README, MIT licence,
website with privacy policy (`site/`, GitHub Pages), GitHub release.

## Phase 8 — Several folders (approved)
Spec: `PRODUCT_SPECIFICATION.md`, "Several folders".
- Core: all backup sets loaded; one engine per folder sharing one Drive client and upload pool;
  overlap check; naming with the drive letter; stopping a folder keeps its records.
- Status contract (`status.rs` ⇄ `status.ts`): combined state plus one entry per folder.
- UI: folder list and row menu on the main window; Settings split into Backup and App tabs.
- Tray and notifications name the folder.
- Tests: the 12 one-way tests with two folders at once; a missing folder leaves the others
  running; stopping a folder changes nothing in Drive; overlapping folders are refused.

