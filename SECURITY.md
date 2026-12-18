# Security

## Reporting a vulnerability

Please don't open a public issue. On this repository's **Security** tab, choose **Report a vulnerability** and describe what you found, how to reproduce it, and which version you used.

Only the latest release gets fixes.

## What LOG touches

- Reads and writes its own files in `%USERPROFILE%\.focus_timer\`.
- Writes or removes one value, `TimeLog` (the app's first name), under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, only when you change "Start with Windows".
- Starts Windows Explorer when you choose "Open log file" or "Open data folder".
- Reads three system fonts from the Windows folder.

It makes no network connections, needs no administrator rights, has no updater, and stores no passwords or keys.

## Staying safe

Keep the exe in a folder only you can write to, not in Downloads or on an exFAT/FAT drive. Anyone who can write to that folder could replace the exe. LOG loads Windows' own DLLs from System32 only, so files placed beside it are ignored.
