# LOG

<img src="assets/logo.png" alt="L:OG in white pixel letters on red" width="128">

A tiny focus timer and time log for Windows. It lives as a small pill in the corner of your screen, grows into a panel when you click it, and writes every session to a plain CSV file on your own PC.

![Demo: the pill opens into the panel, a 60-minute task runs and logs itself, the pill moves to another display, and the full view shows today and the history](docs/demo.webp)

*Made-up data. [Download the video with sound](https://github.com/hardikgaikwad/LOG/raw/main/docs/demo.mp4) (4 MB).*

## What it does

- **Two kinds of task.** Countdown tasks (say, 60 minutes) beep and log themselves at zero. Open-ended tasks count up until you stop them.
- **Custom tasks for today.** They drop off the list at midnight; their time stays in your history.
- **Honest time.** Pausing is a break. Breaks are logged separately and never count as work.
- **Today, history and settings.** Totals per task, a day-by-day grid, and ranges from 4 weeks to all time.
- **Fix mistakes.** Edit or delete any of today's sessions.
- **Crash recovery.** A running session is saved every 5 seconds, and you can resume it after a restart.

![Today](docs/today.png)
![History, all time](docs/history.png)

*Screenshots show made-up data.*

## Install

You need 64-bit Windows 10 or 11.

1. Download the zip from this repository's Releases page.
2. Extract it to a permanent folder that only you can write to, such as `C:\Users\<you>\Apps\LOG`. Don't run it from Downloads.
3. Run `LOG-0.2.1.exe`. The exe isn't code-signed, so Windows may show "Windows protected your PC". Choose **More info**, then **Run anyway** if you trust the download.

To check a download, compare its hash with the `.sha256` file next to it:

```powershell
Get-FileHash .\LOG-0.2.1-windows-x64.zip -Algorithm SHA256
```

## Your data

Everything is in `%USERPROFILE%\.focus_timer\`:

| File | Contents |
| --- | --- |
| `log.csv` | One row per session |
| `tasks.json` | Your task list and settings |
| `current.json` | The session in progress, removed when it ends |
| `pending.csv` | Finished sessions waiting for `log.csv` to be free, removed once added |

LOG makes no network connections and collects nothing. "Start with Windows" adds one entry for your user account; turn it off in the app before deleting the exe.

You can open `log.csv` in Excel. While Excel has it locked, finished sessions wait in `pending.csv` and are added when you close it.

## Build from source

Install [Rust](https://rustup.rs) 1.95 or later, then:

```powershell
cargo test
cargo run --release
```

To make the shareable zip in `dist\`, using the `x86_64-pc-windows-gnu` toolchain and `windres` from [MSYS2](https://www.msys2.org) for the icon:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package.ps1
```

| File | Role |
| --- | --- |
| `src/app.rs` | The three views and all interaction |
| `src/session.rs` | Timer logic: active time, breaks, countdown |
| `src/store.rs` | Settings, log and crash-recovery files |
| `src/stats.rs` | Totals and history |
| `src/when.rs` | Dates and times |
| `src/drag.rs` | Dragging across displays |
| `src/place.rs` | Where the pill and windows go on your displays |
| `src/win.rs` | All Windows API calls and every `unsafe` block |
| `src/pixel.rs`, `src/theme.rs` | Pixel digits, colours and motion |

[SECURITY.md](SECURITY.md) explains how to report a vulnerability.

## License

[MIT](LICENSE). The release zip includes the licences of the libraries LOG uses.
