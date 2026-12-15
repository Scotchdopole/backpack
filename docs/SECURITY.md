# Backpack — Security

Security is a design constraint in every phase, not a final step.

## Secrets
- The OAuth client ID and secret live only in `%APPDATA%\Backpack\google-client.json`,
  outside the repository (`docs/GOOGLE_SETUP.md`). Its `Debug` output redacts the secret.
  Google documents that a desktop client's secret is not confidential; security rests on
  PKCE + state, not on it.
- The refresh token is stored only in **Windows Credential Manager** (`keyring-core` + Windows store).
  Access tokens live in memory only. No token ever reaches the interface, a log, a config
  file or the database.
- `.gitignore` excludes `.env*`, `client_secret*.json`, `/secrets/`, databases and logs.

## OAuth
- Authorization code flow with PKCE (S256) and a random `state`, via the system browser
  and a loopback redirect on `127.0.0.1` (never all interfaces) with a random port. Only
  a redirect carrying the expected `state` is accepted; requests are capped at 8 KB.
  The sign-in gives up after 10 minutes. No embedded browser.
- If the user unticks the Drive permission on Google's consent screen, nothing is stored.
- Scope: `drive.file` only (least privilege, `DECISIONS.md` D3).
- Refresh failures with `invalid_grant` move to "Sign in to Google again"; the token is
  deleted, never retried in a loop.

## Network
- HTTPS only (`reqwest` + `rustls`, certificates checked against the Windows trust store,
  no OpenSSL); the client refuses plain HTTP. Only Google endpoints are contacted.
- Drive IDs are percent-encoded into request paths; names are escaped in search queries.

## Filesystem
- All paths are resolved relative to the chosen root; anything that would resolve outside
  it (via `..`, links or junctions) is rejected. Symbolic links and junctions are skipped.
  Right before a file is read, its real path is resolved again, so a folder replaced by a
  junction after the scan cannot lead the upload outside the root.
- Cloud placeholders (OneDrive "online-only") are never opened, so they are never
  downloaded by reading them.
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
