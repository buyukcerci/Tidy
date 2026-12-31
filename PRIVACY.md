# Tidy privacy policy

[Tidy](README.md) · [Install](README.md#install-and-run) · [Connect Google Drive](docs/connect-google-drive.md) · [Drive scan](docs/drive-scan.md) · [Build and develop](docs/development.md) · **Privacy**

Last updated: December 16, 2026

Tidy is a desktop app that helps you clean up your own Google Drive. It runs
entirely on your computer.

## What Tidy reads

Tidy asks Google for access to your Drive so it can read file metadata: names,
sizes, types, dates, folders and sharing details. It never downloads or reads
the contents of your files.

Tidy also reads your Google account's name, email address and account ID so it
can show which account is connected.

## Where your data goes

- Everything stays on your computer. Tidy has no server and sends your data to
  nobody except Google itself, through Google's own APIs.
- File metadata and settings are kept in a local database in Tidy's app data
  folder.
- Your sign-in token is kept in your system keychain.
- Tidy only changes your Drive when you ask it to, for example to move a file
  to the trash.

## Your control

- Disconnect your account in Tidy at any time. Tidy revokes its Google access
  and removes the token from your keychain, and can erase its local data.
- You can also remove Tidy's access from your Google Account under Security,
  Third-party apps with account access.

Tidy's use of information received from Google APIs follows the
[Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy),
including the Limited Use requirements.

## Contact

Questions about this policy: open an issue at
https://github.com/buyukcerci/Tidy/issues.
