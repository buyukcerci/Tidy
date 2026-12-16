# Tidy

Tidy is a Tauri desktop application for safe, metadata-only Google Drive
cleanup. It uses React, TypeScript, Rust, and SQLite.

The Google refresh token is kept in the system keychain. On Linux this needs a
Secret Service provider such as KWallet or GNOME Keyring.

## Connecting Google Drive

Tidy uses your own Google Cloud OAuth client, so nothing passes through a
third-party server. The setup wizard in the app walks through it in about five
minutes and opens each Google Cloud page for you:

1. Create a project.
2. Turn on the Google Drive API.
3. Set up the consent screen (External audience).
4. Publish the app so its status reads In production. In Testing, Google
   signs Tidy out every 7 days.
5. Create a Desktop app client and download its JSON.
6. Drop the file into Tidy, choose it, or paste it. Tidy also offers the newest
   `client_secret*.json` it finds in your Downloads folder.

At sign-in Google warns that the app is unverified. That is expected for your
own client: choose Advanced, then Go to Tidy.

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
