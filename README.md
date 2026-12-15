<p align="center">
  <img src="assets/screenshots/upToDate@2x.png" width="420" alt="The Backpack window: up to date, backing up D:\Documents to Backpack › Documents in Google Drive.">
</p>

# Backpack

A one-way backup of your folders on your Windows PC to Google Drive.

Backpack copies the folders you choose to `My Drive / Backpack / <folder>` and keeps those copies
current. It never deletes, overwrites or downloads anything in your Drive.

**[Download for Windows](https://github.com/Scotchdopole/backpack/releases/latest/download/Backpack-Setup.exe)**
· [Website](https://scotchdopole.github.io/backpack/) · [Privacy policy](https://scotchdopole.github.io/backpack/privacy.html)

Free and open source (MIT). Windows 11, 64-bit. Installs for your user account, no administrator
rights needed. The installer is not code-signed yet, so Windows may warn that the publisher is
unknown: choose *More info*, then *Run anyway*.

## What it never does

| | |
|---|---|
| Delete | Delete a file or folder on your PC and its Drive copy stays where it is. |
| Overwrite without history | A changed file becomes a new version of the same Drive file. A copy someone edited in Drive is kept forever before yours replaces it. |
| Download | Nothing comes back from Drive. Changes made there never reach your PC. |
| See the rest of your Drive | It uses Google's `drive.file` permission: only the files Backpack created are visible to it. |

## How it works

- Choose a folder and connect Google Drive; sign-in happens in your own browser. Add more folders
  whenever you like; stopping one leaves its Drive copy where it is.
- Close the window and Backpack keeps working from the notification area. A file is uploaded once it
  stops changing, and every upload is checked against Drive's checksum.
- Renames and moves move the Drive copy. Pause whenever you like; on a metered connection it waits.
  Large uploads resume where they stopped, even after a restart.
- Your sign-in stays in Windows Credential Manager. There is no Backpack server, account or tracking.

## Building from source

Requirements: Windows 11, [Rust](https://rustup.rs) (stable, MSVC), Visual Studio Build Tools 2022
and Node.js 22 or newer.

```powershell
npm install
npm run tauri dev                 # run the app
cargo test --workspace            # 120+ tests, no Google account needed
npm run tauri build               # build the installer
```

A build from source needs its own Google OAuth client: create a *Desktop app* client and save its
JSON as `%APPDATA%\Backpack\google-client.json` ([step by step](docs/GOOGLE_SETUP.md)). Release
builds have the project's client built in by `scripts/release.ps1`; a client file, when present,
always takes precedence.

## Project

| | |
|---|---|
| `crates/core` | All backup logic: scanning, uploads, the Drive client, the database. No UI. |
| `src-tauri` | The desktop shell: window, tray, notifications. |
| `ui` | The interface (Svelte). |
| `site` | The website. |
| `docs` | [Product specification](docs/PRODUCT_SPECIFICATION.md), [architecture](docs/ARCHITECTURE.md), [design](docs/DESIGN.md), [security](docs/SECURITY.md), [decisions](docs/DECISIONS.md). |

The one-way rules are tested end to end in
[`crates/core/src/one_way_tests.rs`](crates/core/src/one_way_tests.rs).

Found a problem? [Open an issue](https://github.com/Scotchdopole/backpack/issues).

---

MIT licence. Not affiliated with Google. Google Drive is a trademark of Google LLC.
