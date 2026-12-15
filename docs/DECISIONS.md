# Decision log

Newest last. Each entry: the decision, why, and what it rules out.

## D1 — Tauri 2 over egui, iced, Slint (2026-12-08)
Tauri gives a pure-Rust backend with an HTML/CSS interface — the only option that
realistically reaches the required visual polish — plus official tray, autostart,
notification and single-instance plugins. Small binary (uses the system WebView2).
Rules out: immediate-mode UIs with non-native text rendering.

## D2 — Windows 11 only (2026-12-08)
The user's platform. Allows Windows-specific APIs (file IDs, metered-network detection,
Credential Manager) without abstraction layers.

## D3 — `drive.file` scope only (2026-12-08)
Backpack can only see and change files it created. This is the strongest available
guarantee that a bug cannot touch the rest of the user's Drive, and it allows a personal
OAuth app to be published to Production without verification (avoiding the 7-day token
expiry of Testing mode). Consequence: Backpack creates its own destination
(`My Drive / Backpack / <folder>`); it cannot back up into a pre-existing user folder.

## D4 — Separate `backpack-core` crate (2026-12-08)
All logic in a crate with no Tauri dependency, so the engine is testable headless with a
fake Drive. The shell stays thin.

## D5 — Svelte 5 + TypeScript, no component library (2026-12-08)
Compiled, tiny runtime; reactive state for ~15 states. A component library would impose
another design language. Rules out: React, UI kits.

## D6 — Dark-only interface, own identity (2026-12-08)
User choice. Geist variable (SIL OFL, Latin subset only) for all text; Roboto Medium only
inside Google's sign-in button, which Google's branding guidelines require.

## D7 — TypeScript pinned to 6.x (2026-12-08)
`svelte-check` 4.7 does not yet support TypeScript 7. Revisit when it does.

## D8 — Window controls in the interface (2026-12-08)
`decorations: false` with a custom title bar so the window matches the design; Windows 11
still draws rounded corners and the shadow (`shadow: true`). Close quits until Phase 5
adds the tray, when it becomes hide-to-tray.

## D9 — Design skill applied selectively (2026-12-08)
`/design-taste-frontend` targets marketing websites. Its system rules are applied
(one accent, warm near-black, hairlines, sentence case, ≥13px text, verb+object buttons,
150/120/90 ms hover/press timings, visible focus ring, reduced motion, no violet, real logos
in their own colours). Its page rules (heroes, photographs, one section per screen, the
web checker) do not apply to a 420×560 utility. Deliberate deviation: 14px body text and
36px controls, the Windows desktop norm, instead of the skill's 16px / 44px web sizes.

## D10 — OAuth written by hand instead of the `oauth2` crate (2026-12-08, Phase 3)
Deviation from the Phase 1 plan, made because the needed flow is small (PKCE, loopback,
code exchange, refresh — ~250 lines) and the `oauth2` crate brings its own HTTP adapter
and a second set of types to map. Every step is unit-tested against a mock token endpoint,
including PKCE against the RFC 7636 test vector. One dependency fewer.

## D11 — HTTP: `reqwest` 0.13 with rustls and the Windows certificate store (Phase 3)
reqwest's default `rustls` feature uses `aws-lc-rs` and `rustls-platform-verifier`, so TLS
certificates are verified against Windows' own trust store (works behind corporate
proxies, follows Windows updates). No OpenSSL. The production client is HTTPS-only.

## D12 — Credential Manager via `keyring-core` + `windows-native-keyring-store` (Phase 3)
`keyring` 4 split into a core and per-platform stores; using the two pieces directly keeps
only the Windows store. Persistence `Local`: the token never roams to other machines.

## D13 — Data location `%APPDATA%\Backpack` (Phase 3)
Database, logs and the user's `google-client.json` live in `%APPDATA%\Backpack`, a name the
user can find (rather than Tauri's `%APPDATA%\app.backpack.desktop`). The shell passes this
path explicitly in Phase 5.

## D14 — SQLite introduced in Phase 3 for the backup set (Phase 3)
The Drive destination ID must survive restarts as soon as it exists, so the store starts
now with one table; Phase 4 adds tables as new migrations (`PRAGMA user_version`).
`rusqlite` with bundled SQLite, WAL, `synchronous=FULL`.

## D15 — "Backup folder is gone" is its own state (Phase 3)
A destination deleted forever (or no longer visible) is distinct from one in the trash: the
user cannot restore it, so the only action offered is "Start a new backup folder".

## D16 — Engine dependencies (Phase 4)
- `notify` 9 (default features off): file-system events (ReadDirectoryChangesW).
- `file-id`: Windows file IDs, to recognise renames and moves without re-uploading.
- `md-5`: MD5, the checksum Drive reports, to verify uploads.
- `bytes`: cheap, cloneable upload bodies (already in the tree through reqwest).
- `windows` (`Networking_Connectivity` only): metered/offline state, as Windows sees it.

## D17 — A file re-created at a deleted file's path becomes a new version (2026-12-15, Phase 4)
User decision. The Drive copy of the deleted file is reused: identical content is not
uploaded at all; different content is a normal new revision (Drive keeps the old one in
its 30-day history).

## D18 — Lost answers never create duplicates (Phase 4)
A create (folder or file) is not repeated after a timeout. Before a retry, Backpack looks
in that Backpack folder for an item of that name that no record owns, and adopts it.

## D19 — Continuing an existing destination never overwrites (Phase 4)
When the user continues an existing backup folder, local items are linked to Drive items
of the same path, files only if their MD5 is identical. A different file of the same name
stays untouched; the local one is uploaded beside it (Drive allows equal names).

## D20 — Rename detection: path, then Windows file ID (Phase 4)
Deviation from the plan's "file ID, then size + MD5": a size + MD5 fallback only helps
moves across volumes into the folder and costs a full read of every candidate. Such a
move is uploaded as a new file; the old Drive copy stays. A Drive copy the user moves
elsewhere in Drive stays Backpack's: later versions still go to that same file.

## D21 — No separate `plan` or `watch` modules (Phase 4)
The one-way rules ended up as queries over the records (`store`) and the reconcile step
(`scan`); the watcher is a few lines in `engine`. Separate modules would only forward.

## D22 — Phase 5 dependencies
- `log` 0.4 (core): the logging facade. The file logger itself is ~100 lines in
  `logs.rs` (1 MiB files, 3 kept) instead of a logging framework.
- Tauri plugins, all version 2 and all driven from Rust commands, so the interface gets no
  new permissions: `single-instance`, `autostart` (Run key, `--hidden`), `dialog` (folder
  picker), `notification` (problems only), `opener` (fixed Google URLs, the logs folder).
- Tauri features `tray-icon`, `image-png`; `windows-registry` 0.6 to read whether the
  taskbar is light or dark, so the tray glyph stays visible on both.
- `tokio` (`sync`, `time`) in the shell for the wake check and the folder picker.

## D23 — Application flow lives in the core (Phase 5)
`app::Controller` holds the setup steps, sign-in, the existing-destination question,
pause (persisted in a `settings` table) and the engine's lifecycle, behind a `Google`
trait, so the flow is tested against the fake Drive. The shell maps clicks to its methods.
Choosing another folder starts a new backup set; the old backup stays in Drive untouched.
Errors reach the interface as codes; `copy.ts` turns them into words.

## D24 — Wake from sleep by clock gap (Phase 5)
A 30-second tick that finds more than 90 seconds passed means the PC slept; Backpack then
rescans. No power-event subscription needed.

## D25 — Backpack's data folder is never backed up (Phase 6, user-approved)
If the chosen folder contains `%APPDATA%\Backpack` (e.g. a whole user profile), that folder
is left out of scans and watcher events. Otherwise its database and log, which change with
every upload, would be uploaded endlessly.

## D26 — Partial indexes for status counts (Phase 6)
Status is recomputed on every engine wake-up. Two partial indexes (pending uploads, failing
items) keep those counts from reading every entry of a large folder. Measured with the fake
Drive: 10,000 files back up in ~4 min locally (Drive's own latency dominates in practice);
a rescan of an unchanged 10,000-file folder takes ~0.15 s. `synchronous=FULL` is kept.

## D27 — The twelve one-way safety tests (Phase 6)
`crates/core/src/one_way_tests.rs` holds the brief's twelve tests, numbered as there, each
running the whole engine against the fake Drive with a database file. They also assert
that only additive Drive operations happen and that no earlier item or version is lost.

## D28 — The project's Google client is built into release builds (Phase 7, user-approved)
So that anyone can sign in without creating a Google Cloud client. `scripts/release.ps1`
passes the client JSON to the compiler (`BACKPACK_GOOGLE_CLIENT`); it is never in Git. A
`google-client.json` in `%APPDATA%\Backpack` still takes precedence (development, or a user's
own client). Google documents that a desktop client's secret is not confidential; security
rests on PKCE + state. The Google app must be "In production" for others to sign in.

## D29 — Installer and distribution (Phase 7)
Tauri's NSIS installer, per-user (no administrator rights), uninstall also removes the
start-at-sign-in entry. Not code-signed yet (SmartScreen warns). Released on GitHub under the
MIT licence; the stable asset name `Backpack-Setup.exe` lets the website link to the latest.

## D30 — Website (Phase 7)
A static download page and privacy policy in `site/`, published by GitHub Pages. It uses the
app's design system (tokens, Geist, hairlines, one primary action) and the design skill's
system rules and copy check, not its marketing-page machinery (photographs, effects,
gate), as in D9. It shows a real screenshot of the app.

## D31 — Several folders (Phase 8, user-approved)
Each folder is its own backup set with its own engine and Drive folder; the controller
combines their states (the one that matters most wins, a problem names its folder). A stopped
folder keeps its set, so adding the path again continues into the same Drive folder; nothing
in Drive changes when a folder is stopped. Folders inside or around a backed-up one, the system
drive's root, the Windows and Program Files folders and Backpack's own data are refused. A
name already used in Drive gets the drive letter, then the parent's name, then a number;
Drive folders are never renamed. Uploads share one pool of three: a first backup may use two,
so edits in folders already backed up always have a slot (a single folder's first backup
therefore runs two uploads at once, not three). The upgrade from 0.1.0 keeps the newest set
and marks older, unused ones stopped; nothing is uploaded again.
