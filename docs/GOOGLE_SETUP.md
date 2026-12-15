# Google setup

Backpack talks to Google Drive through **your own** Google Cloud project. This is a
one-time setup, about 10 minutes. You only need a Google account.

> **Keep this project.** With the `drive.file` permission, Google ties the files Backpack
> creates to this Cloud project. If you delete the project and make a new one, Backpack
> loses access to its earlier backups (they stay in your Drive, untouched, but Backpack
> can no longer see them).

## 1. Create the project
1. Open <https://console.cloud.google.com/> and sign in.
2. Project picker (top bar) → **New project** → name it `Backpack` → **Create**, and select it.

## 2. Enable the Google Drive API
**APIs & Services → Library** → search **Google Drive API** → **Enable**.

## 3. Configure the consent screen (Google Auth Platform)
1. **APIs & Services → OAuth consent screen** (opens *Google Auth Platform*) → **Get started**.
2. **App information:** app name `Backpack`, user support email: your address.
3. **Audience:** **External**. **Contact information:** your address. Accept and **Create**.
4. **Data access → Add or remove scopes** → filter for `drive.file` → tick
   `.../auth/drive.file` ("See, edit, create and delete only the specific Google Drive files
   you use with this app") → **Update** → **Save**. Add no other scopes.
5. **Audience → Test users → Add users** → your own Google address → **Save**.
   While the app is in *Testing*, only listed test users can sign in; anyone else gets
   "Access blocked … Error 403: access_denied".
6. **Later, before relying on Backpack daily: publish.** In *Testing*, Google ends the
   sign-in after 7 days, so Backpack would ask you to sign in again every week.
   - Google requires an app name, support email, **homepage URL** and **privacy policy
     URL** (both public pages) on the **Branding** page before **Audience → Publish app**
     is allowed. Their domain may also need adding under *Authorized domains*.
   - `drive.file` is a non-sensitive scope, so publishing should not need Google's review.
   - Signing in may then show "Google hasn't verified this app". That is expected for a
     personal project: choose **Advanced → Go to Backpack**.

## 4. Create the OAuth client
1. **Clients → Create client** → Application type **Desktop app** → name `Backpack desktop`
   → **Create**.
2. **Download JSON** from the dialog (or the client's row later).

## 5. Give the file to Backpack
Save the downloaded file as:

```
%APPDATA%\Backpack\google-client.json
```

In PowerShell (adjust the source file name):

```powershell
New-Item -ItemType Directory -Force "$env:APPDATA\Backpack" | Out-Null
Move-Item "$env:USERPROFILE\Downloads\client_secret_*.json" "$env:APPDATA\Backpack\google-client.json"
```

This file stays on your computer. It is never committed (see `SECURITY.md`); Google states
that a desktop client's secret is not truly secret, and Backpack's sign-in is protected by
PKCE instead.

## 6. Check it (developers, Phase 3)
```powershell
cargo run -p backpack-core --example connect_google
```
Your browser opens Google's sign-in. After you allow access, the terminal shows your
account and creates `My Drive / Backpack / Connection test`. Remove that test folder in
Drive yourself whenever you like; Backpack never deletes anything.

To forget the sign-in on this computer:
```powershell
cargo run -p backpack-core --example connect_google -- --sign-out
```
To revoke Backpack's access entirely: <https://myaccount.google.com/connections>.
