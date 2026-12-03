<p align="center"><img src="assets/icon_preview.png" width="96" alt="Power Tracker icon"></p>

# Power Tracker

A tiny Windows app that tracks how much electricity your PC uses, which apps use it, and what it costs you.

- **Live watts** for PC + monitor, split into CPU, GPU, rest of system and monitor
- **Per-app energy**: see which apps cost you the most, live and over time
- **Bill estimate**: today, this month, expected full-month bill, monthly history
- **Any currency** and your own price per unit (kWh)
- **Tray icon** with live watts and cost per hour on hover
- **Start with Windows** on/off switch in Settings (and the tray menu)
- **History survives restarts** (local SQLite, daily backup)
- Light and dark mode, CSV export

## How light is it

- 3 MB single exe, written in Rust
- About 40 MB RAM and ~0.01% CPU while tracking in the background
- The dashboard window uses the WebView2 engine built into Windows and frees its memory when you close it

## Install

Requires Windows 10/11 (x64) and the Rust toolchain.

```powershell
cargo build --release
.\target\release\power-tracker.exe install
```

`install` copies the app to `%LOCALAPPDATA%\PowerTracker`, starts it at login, and adds Start menu and Desktop shortcuts.

Other commands:

```powershell
power-tracker.exe report      # print today / month / projected bill
power-tracker.exe uninstall   # stop, remove auto-start and shortcuts (keeps history)
```

If the build fails with linker error `LNK1104`, your folder path is too long. Build with a shorter target dir: `$env:CARGO_TARGET_DIR="C:\pt-build"`.

## How it measures

| Part | Source |
|---|---|
| GPU | Measured from the NVIDIA driver (NVML) |
| CPU | Estimated from CPU load between idle and full-load watts |
| Rest of system | Fixed estimate (motherboard, RAM, SSD, fans) |
| Monitor | Fixed watts while on, standby after display timeout |
| Power supply loss | Divided by PSU efficiency |
| Per app | CPU watts above idle split by each app's CPU time; GPU watts above idle split by Windows per-app GPU usage |

All estimates can be tuned in **Settings** to match your hardware. A plug-in watt meter is the best way to calibrate them.

## Privacy

Everything stays on your PC. The dashboard is served only on `127.0.0.1` and rejects requests from other sites.
