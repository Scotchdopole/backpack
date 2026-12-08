//! Developer check against a real Google account (Phase 3). Not part of the app.
//!
//! ```powershell
//! cargo run -p backpack-core --example connect_google              # sign in, then find or create "Backpack/Connection test"
//! cargo run -p backpack-core --example connect_google -- Documents # same, for a folder called "Documents"
//! cargo run -p backpack-core --example connect_google -- --sign-out
//! ```
//!
//! Needs `%APPDATA%\Backpack\google-client.json` (see `docs/GOOGLE_SETUP.md`).
//! It creates at most two empty folders in your Drive and never deletes anything.

use backpack_core::auth::{AccessTokens, AuthEndpoints, CredentialManager, GoogleSession, OAuthClient};
use backpack_core::destination::{self, Resolution};
use backpack_core::drive::{DriveApi, HttpDrive};

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let argument = std::env::args().nth(1);
    let data_dir = backpack_core::data_dir().ok_or("APPDATA is not set")?;
    let client = OAuthClient::load(&data_dir.join("google-client.json")).map_err(|e| e.to_string())?;
    let http = backpack_core::http_client().map_err(|e| e.to_string())?;
    let secrets = CredentialManager::open().map_err(|e| e.to_string())?;
    let session = GoogleSession::new(http.clone(), client, AuthEndpoints::default(), secrets);

    if argument.as_deref() == Some("--sign-out") {
        session.sign_out().await.map_err(|e| e.to_string())?;
        println!("Signed out. The refresh token was removed from Credential Manager; Drive is unchanged.");
        return Ok(());
    }

    if session.is_signed_in().map_err(|e| e.to_string())? {
        println!("Using the saved sign-in from Credential Manager.");
    } else {
        println!("Opening Google sign-in in your browser…");
        session
            .sign_in(open_in_browser, std::future::pending())
            .await
            .map_err(|e| e.to_string())?;
        println!("Signed in. Refresh token saved in Windows Credential Manager.");
    }
    session.access_token().await.map_err(|e| e.to_string())?;

    let drive = HttpDrive::new(http, session);
    println!("Account: {}", drive.account_email().await.map_err(|e| e.to_string())?);

    let name = argument.unwrap_or_else(|| "Connection test".into());
    match destination::resolve_by_name(&drive, &name).await.map_err(|e| e.to_string())? {
        Resolution::Ready(found) => println!("Destination ready: {} (ID {})", found.display_path, found.folder),
        Resolution::HasFiles(found) => println!(
            "Destination {} already holds files. The app will ask whether to continue it or start a new one.",
            found.display_path
        ),
        Resolution::Trashed | Resolution::Missing => unreachable!("only known IDs can be trashed or missing"),
    }
    Ok(())
}

fn open_in_browser(url: &reqwest::Url) -> Result<(), String> {
    // Opens the default browser without going through a shell, so the URL's
    // `&` characters are passed through untouched.
    std::process::Command::new("rundll32")
        .arg("url.dll,FileProtocolHandler")
        .arg(url.as_str())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}
