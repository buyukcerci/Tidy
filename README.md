# Tidy

[Install](#install-and-run) · [Connect Google Drive](docs/connect-google-drive.md) · [Drive scan](docs/drive-scan.md) · [Build and develop](docs/development.md) · [Privacy](PRIVACY.md)

Tidy is a desktop app that shows what you could clean up in your Google Drive.
It scans the details of your files, such as name, size and dates, and lists:

- **Duplicate copies:** files with the same checksum and size.
- **Large files:** 100 MB or more.
- **Not used in a year:** files you have neither opened nor changed.

## What it does to your Drive

Nothing in your Drive changes. This version only reads file details. It never
downloads file contents, and it never moves, edits or deletes anything. The
Review queue and History pages in the app are still empty.

Tidy has no server. Scan results stay in a database on your computer, and your
sign-in token stays in the system keychain. See the
[privacy policy](PRIVACY.md).

## Install and run

There is no ready-made download yet, so you run Tidy from its source. Install
[Node.js, Rust and Tauri's system packages](docs/development.md#what-you-need),
then:

```bash
git clone https://github.com/buyukcerci/Tidy.git
cd Tidy
npm install
npm run tauri dev
```

In the app, press **Set up Google sign-in**. A wizard helps you make your own
Google client, which takes about five minutes.

On Linux the system keychain needs a Secret Service provider such as KWallet or
GNOME Keyring.

## Read more

- [Connect Google Drive](docs/connect-google-drive.md): the setup wizard step by
  step, and what Google shows when you sign in.
- [Drive scan](docs/drive-scan.md): what the scan reads and how it fills each
  list.
- [Build and develop](docs/development.md): what you need, the commands, and
  building with a default Google client.

Tidy is under the [MIT License](LICENSE).
