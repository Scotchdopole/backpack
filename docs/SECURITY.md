# Backpack — Security

Security is a design constraint in every phase, not a final step.

## Secrets
- The OAuth client ID and secret live only in a local file excluded from Git (format and
  location defined in Phase 3 with `docs/GOOGLE_SETUP.md`). Google documents that a
  desktop client's secret is not confidential; security rests on PKCE + state, not on it.
- The refresh token is stored only in **Windows Credential Manager** (`keyring` crate).
  Access tokens live in memory only. No token ever reaches the interface, a log, a config
  file or the database.
- `.gitignore` excludes `.env*`, `client_secret*.json`, `/secrets/`, databases and logs.

## OAuth
- Authorization code flow with PKCE (S256) and a random `state`, via the system browser
  and a loopback redirect on `127.0.0.1` with a random port. No embedded browser.
- Scope: `drive.file` only (least privilege, `DECISIONS.md` D3).
- Refresh failures with `invalid_grant` move to "Sign in to Google again"; the token is
  deleted, never retried in a loop.

## Network
- HTTPS only (`reqwest` + `rustls`, no OpenSSL). Only Google endpoints are contacted.

## Filesystem
- All paths are resolved relative to the chosen root; anything that would resolve outside
  it (via `..`, links or junctions) is rejected. Symbolic links and junctions are skipped.
- Remote names are never used to build local paths (nothing is ever downloaded).
- Files are opened read-only with sharing that does not block other applications.

## Interface (WebView)
- Strict Content-Security-Policy (`src-tauri/tauri.conf.json`): only bundled scripts,
  styles and fonts; IPC only. Prototype freezing on.
- Capabilities grant the window only the commands it uses (`src-tauri/capabilities/`).
- The interface never receives tokens or credentials.

## Logs
- Local only, rotated. Never tokens, auth codes or headers. File paths are logged because
  they are needed to explain which file failed; logs stay on the machine.

## Review checklist (each phase)
- [ ] No new secret can reach Git, logs, the DB or the interface.
- [ ] New Drive calls are non-destructive and listed in `ARCHITECTURE.md`.
- [ ] New capabilities are the minimum required.
- [ ] New dependencies are justified in `DECISIONS.md`.
