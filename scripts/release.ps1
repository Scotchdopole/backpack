# Builds the Windows installer with the Google client built in.
#
#   ./scripts/release.ps1 [-ClientFile path\to\google-client.json]
#
# The client JSON is read from your own machine and passed to the compiler
# through an environment variable; it is never written into the repository.

param(
    [string]$ClientFile = (Join-Path $env:APPDATA "Backpack\google-client.json")
)
$ErrorActionPreference = "Stop"

if (-not (Test-Path $ClientFile)) {
    throw "Google client file not found: $ClientFile (see docs/GOOGLE_SETUP.md)"
}
$env:BACKPACK_GOOGLE_CLIENT = Get-Content -Raw $ClientFile
try {
    # npm reports progress on stderr; only its exit code tells failure.
    $ErrorActionPreference = "Continue"
    npm run tauri build
    $ErrorActionPreference = "Stop"
    if ($LASTEXITCODE -ne 0) { throw "build failed" }
} finally {
    Remove-Item Env:BACKPACK_GOOGLE_CLIENT
}

$installer = Get-ChildItem "target\release\bundle\nsis\*-setup.exe" | Sort-Object LastWriteTime | Select-Object -Last 1
$hash = (Get-FileHash $installer.FullName -Algorithm SHA256).Hash.ToLower()
Write-Host "Installer: $($installer.FullName)"
Write-Host "SHA-256:   $hash"
