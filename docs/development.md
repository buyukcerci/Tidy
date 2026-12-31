# Build and develop

[Tidy](../README.md) · [Install](../README.md#install-and-run) · [Connect Google Drive](connect-google-drive.md) · [Drive scan](drive-scan.md) · **Build and develop** · [Privacy](../PRIVACY.md)

Tidy is a Tauri 2 app. The window is React and TypeScript, the backend is Rust,
and data is kept in SQLite.

## What you need

- Node.js 20.19 or later in the 20 series, or 22.12 or later.
- Rust and the system packages that Tauri lists for
  [Linux, macOS and Windows](https://v2.tauri.app/start/prerequisites/).
- On Linux, also the D-Bus development files (`libdbus-1-dev` on Debian and
  Ubuntu). The keychain library is built against them.

## Run the app

```bash
npm install
npm run tauri dev
```

This also starts the frontend on port 1420, so don't leave `npm run dev` running
beside it. `npm run dev` on its own serves only the frontend, without the Rust
backend.

## Check your changes

```bash
npm run build
cargo check --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
```

## Build with a default Google client

A build can carry a Google OAuth client (Desktop app type), so users only press
**Connect Google Drive**. The client is read from your own machine at build time
and is never committed. Point Tidy to the JSON file you downloaded from Google
Cloud:

```fish
# fish
set -x TIDY_GOOGLE_CLIENT_FILE ~/Downloads/client_secret_XXXX.json
npm run tauri build
```

```bash
# bash or zsh
export TIDY_GOOGLE_CLIENT_FILE=~/Downloads/client_secret_XXXX.json
npm run tauri build
```

You can set `TIDY_GOOGLE_CLIENT_ID` and `TIDY_GOOGLE_CLIENT_SECRET` instead. If
the file is set too, the file is used.

- A file without an `installed` section is not a Desktop app client, and stops
  the build with a clear error.
- A build without these variables has no default client. Its users
  [make their own](connect-google-drive.md#make-your-own-client).

## Homepage and privacy policy

The setup wizard gives Google the address of `PRIVACY.md` on the main branch, so
keep that file where it is.

`docs/index.html` and `docs/privacy.html` hold the same homepage and privacy
policy as a small website. They are a fallback for GitHub Pages, which is not
switched on. When the policy changes, update `PRIVACY.md` and
`docs/privacy.html` together.
