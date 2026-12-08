# Backpack

A small Windows 11 utility that keeps a one-way backup of a folder in Google Drive.
Choose a folder, connect Google Drive, and Backpack uploads everything and keeps the copy
current. Nothing is ever deleted from Drive, and nothing comes back from it.

> Status: Phase 2 (foundation). The interface is designed; Google Drive and the backup
> engine arrive in Phases 3 and 4. See `docs/DEVELOPMENT_ROADMAP.md`.

## Develop

Requirements: Windows 11, Rust (stable, MSVC), Visual Studio 2022 Build Tools (C++),
Node.js 22+, WebView2 (included with Windows 11).

```powershell
npm install
npm run tauri dev
```

Design preview in a browser: `npm run dev`, then open
`http://localhost:1420/?state=upToDate` (state names in `docs/DESIGN.md`).

Tests: `cargo test --workspace` and `npm run check`.

## Documentation
`docs/` — product specification, architecture, design system, security, decisions, roadmap.
