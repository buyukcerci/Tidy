# Tidy

Tidy is a Tauri desktop application for safe, metadata-only Google Drive
cleanup. It uses React, TypeScript, Rust, and SQLite.

The Google refresh token is kept in the system keychain. On Linux this needs a
Secret Service provider such as KWallet or GNOME Keyring.

## Connecting Google Drive

### Builds with a default Google client

A build can carry a Google OAuth client (Desktop app type), so users only press
**Connect Google Drive**. The client is read at build time from your own
machine and is never committed. Set one of these before building:

```fish
# fish: path to the JSON you downloaded from Google Cloud
set -x TIDY_GOOGLE_CLIENT_FILE ~/Downloads/client_secret_XXXX.json
npm run tauri build
```

or `TIDY_GOOGLE_CLIENT_ID` and `TIDY_GOOGLE_CLIENT_SECRET`. A file whose JSON has
no `installed` section stops the build with a clear error. Builds without these
variables have no default client and open the setup wizard below instead.

If a user has saved their own client in the wizard, it takes priority. While
disconnected they can switch back with "Use Tidy's built-in Google client".

### Using your own client

Tidy can also use your own Google Cloud OAuth client, so nothing passes through
a third-party server. The setup wizard in the app (under "Advanced: use your own
Google client" when a default client is built in) walks through it in about five
minutes and opens each Google Cloud page for you:

1. Create a project.
2. Turn on the Google Drive API.
3. Set up the consent screen (External audience).
4. On the Branding page, add the homepage `https://github.com/buyukcerci/Tidy`,
   the privacy policy `https://github.com/buyukcerci/Tidy/blob/main/PRIVACY.md`
   and the authorized domain `github.com`. Google asks for these before the app
   can be published.
5. Optionally publish the app so its status reads In production. If you stay
   in Testing, add yourself as a test user; Google then signs Tidy out every
   7 days.
6. Create a Desktop app client and download its JSON.
7. Drop the file into Tidy, choose it, or paste it. Tidy also offers the newest
   `client_secret*.json` it finds in your Downloads folder.

Google accepts `github.com` as an authorized domain for your own unverified
client, and the Publish app button turns on once these are saved. `docs/` holds
the same homepage and privacy policy as a GitHub Pages site, as a fallback.

At sign-in Google warns that the app is unverified. That is expected for your
own client: choose Advanced, then Go to Tidy.

## Drive scan

The Drive scan page reads the details of every file you own in My Drive (name,
size, type, dates, checksum, folder) and keeps them in Tidy's local database.
It never downloads file contents and never changes anything in Drive.

From the results it lists:

- **Duplicate copies:** uploaded files with the same checksum and size. Google
  Docs, Sheets and Slides have no checksum, so they are not compared.
- **Large files:** 100 MB or more.
- **Not used in a year:** files you have neither opened nor changed for a year.

The scan reads 1,000 files per request, waits and retries when Google asks it
to slow down, and can be cancelled. A new scan replaces the old results only
when it finishes, so a cancelled or failed scan keeps the last good results.
Clicking a file opens it in Drive.

## Development

```bash
npm install
npm run dev
```

Run the desktop application with:

```bash
npm run tauri dev
```

Validate the frontend and Rust backend with:

```bash
npm run build
cargo check --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
```
