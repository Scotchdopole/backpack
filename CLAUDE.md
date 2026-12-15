# CLAUDE.md — Backpack

Backpack is a small Windows 11 desktop utility that keeps a **one-way backup** of one local
folder in Google Drive. Build less, polish more, protect the user's data.

## Read first
- `docs/PRODUCT_SPECIFICATION.md` — every agreed requirement. Not there → ask, don't invent.
- `docs/ARCHITECTURE.md` — structure, contracts, planned modules.
- `docs/DESIGN.md` — the design system. `docs/SECURITY.md` — security rules.
- `docs/DECISIONS.md` — why things are the way they are. `docs/DEVELOPMENT_ROADMAP.md` — phases.

## Non-negotiable rules
1. **One-way only.** Never delete, trash, overwrite-without-history or download anything in
   Drive. The `DriveApi` trait must never gain delete/trash/download methods.
2. Local deletion never changes Drive. A missing local folder is never "everything deleted".
3. Content is written only to Drive IDs recorded in Backpack's database. Before replacing a
   Drive copy that was edited in Drive, mark that revision `keepForever`.
4. Ambiguous situations involving existing remote data: preserve, and ask the user.
5. Only implement what the user approved. No unrequested features, settings or dependencies.
6. Each phase ends with a review; do not start the next phase without explicit approval.
7. Never claim something works without testing it.

## Stack
Tauri 2 · Rust (edition 2024, stable) · Svelte 5 (runes) + TypeScript 6 · Vite 8 · SQLite
(rusqlite) · reqwest + rustls · `drive.file` scope · Windows Credential Manager (keyring-core).
Google setup for development: `docs/GOOGLE_SETUP.md`.

## Layout
- `crates/core` — `backpack-core`: all logic, no Tauri dependency. Unit-test here.
- `src-tauri` — thin shell: window, tray, commands, OS integration. No backup logic.
- `ui/` — Svelte interface. Tokens `ui/src/styles/tokens.css`; copy `ui/src/lib/copy.ts`.
- `crates/core/src/status.rs` ⇄ `ui/src/lib/status.ts` — the UI contract; change together.

## Commands
```powershell
npm install                     # once
npm run dev                     # UI design preview at http://localhost:1420/?state=upToDate
npm run check                   # svelte-check + TypeScript
npm run tauri dev               # the real app (stop any other server on port 1420 first)
npm run tauri build -- --no-bundle
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run -p backpack-core --example connect_google   # real Google account check
cargo run -p backpack-core --example backup_check     # real Drive backup check (test folder)
```
Rust lives in `%USERPROFILE%\.cargo\bin`; MSVC Build Tools 2022 are required.

## Conventions
- Rust: idiomatic, strong types, `thiserror` errors in the core, no `unwrap` outside tests,
  no `unsafe` (forbidden by workspace lints), async with tokio where I/O-bound.
- Minimal cloning, no dead code, no speculative abstraction, no duplicated logic.
- Interface: components use tokens only, never raw values. No inline `style="…"` attributes
  (blocked by the CSP) — use stylesheets or Svelte `style:` directives.
- Every new dependency gets a line in `docs/DECISIONS.md`.
- Commit after each meaningful milestone; never commit secrets, tokens, user data or builds.

## Design principles
Dark only, ~95% neutral; sage accent only for state/progress/focus, terracotta only for
errors. Geist, nothing under 13px. Hairlines and space, no cards, no shadows, no gradients.
One primary action per view. Hover 150/120ms, press 90ms, no loops, reduced motion honoured.
Use `/design-taste-frontend` for interface work, applying its system rules (`DECISIONS.md` D9).
When in doubt, remove the element.

## Testing requirements
- Core logic is unit-tested against a fake `DriveApi`; no test needs a real Google account.
- The 12 one-way safety tests in the original brief are mandatory before release (Phase 6).
- Run `cargo test`, `cargo clippy` and `npm run check` before every commit.

## Security
No secrets in Git, logs, config, DB or the interface. Tokens only in Credential Manager.
HTTPS only. Least-privilege scope and capabilities. Paths never escape the chosen root.

## Common mistakes to avoid
- Treating Drive as a sync partner (downloading, mirroring deletions).
- Identifying remote files by name instead of Drive ID.
- Uploading a file that is still being written.
- Adding a setting, screen element or dependency "just in case".
- Running `npm run tauri dev` while the preview server holds port 1420.
