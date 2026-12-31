# Drive scan

[Tidy](../README.md) · [Install](../README.md#install-and-run) · [Connect Google Drive](connect-google-drive.md) · **Drive scan** · [Build and develop](development.md) · [Privacy](../PRIVACY.md)

The scan reads the details of every file you own, except those in the trash. It
never downloads file contents and never changes anything in Drive.

## What it reads

- For each file: name, size, type, dates, checksum, folder and whether it is
  shared.
- For your account: how much storage you use, and how much of it is trash.

Files that others own and share with you are left out. Everything the scan reads
is kept in Tidy's local database.

## What it lists

- **Duplicate copies:** uploaded files with the same checksum and size. Google
  Docs, Sheets and Slides have no checksum, so they are not compared.
- **Large files:** 100 MB or more.
- **Not used in a year:** files you have neither opened nor changed for a year.

Each list shows its 50 biggest entries. Clicking a file opens it in Drive.

## While it runs

- The scan reads up to 1,000 files per request. When Google asks it to slow
  down, it waits and tries again.
- You can cancel it at any time.
- New results replace the old ones only when the scan finishes, so a cancelled
  or failed scan keeps the last good results.
