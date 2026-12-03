<p align="center"><img src="assets/icon_preview.png" width="96" alt="Power Tracker icon"></p>

# Power Tracker

A tiny app for Windows and macOS that tracks how much electricity your computer uses, which apps use it, and what it costs you.

- **Live watts**, split into CPU, GPU, rest of system and monitor
- **Per-app energy**: see which apps cost you the most, live and over time
- **Bill estimate**: today, this month, expected full-month bill, monthly history
- **Any currency** and your own price per unit (kWh)
- **Tray / menu-bar icon** with live watts and cost per hour
- **Start at login** on/off switch in Settings (and the tray menu)
- **History survives restarts** (local SQLite, daily backup)
- Light and dark mode, CSV export

## How light is it

- 3 MB single binary, written in Rust
- About 40 MB RAM and ~0.01% CPU while tracking in the background
- The dashboard window uses the system web view (WebView2 on Windows, WebKit on macOS) and frees its memory when you close it

## Download

Get the latest build from [Releases](https://github.com/s-azizkhan/power-tracker/releases/latest):

- `PowerTracker-windows-x64.exe` (Windows 10/11)
- `PowerTracker-macos-arm64.zip` (macOS on Apple Silicon)

Pushing a `v*` tag builds both and publishes a new release.

**Just open it.** On first run the app installs itself (Windows: `%LOCALAPPDATA%\PowerTracker` with Start menu and Desktop shortcuts; macOS: `~/Applications`), turns on start-at-login, and opens. Opening a newer download upgrades in place and keeps your history.

- Windows may show a SmartScreen warning because the app isn't signed: **More info → Run anyway**.
- The macOS app isn't notarized. After unzipping, clear the download flag once: `xattr -dr com.apple.quarantine "Power Tracker.app"`

## Build from source

### Windows 10/11 (x64)

```powershell
cargo build --release
.\target\release\power-tracker.exe install
```

`install` copies the app to `%LOCALAPPDATA%\PowerTracker`, starts it at login, and adds Start menu and Desktop shortcuts.

If the build fails with linker error `LNK1104`, your folder path is too long. Build with a shorter target dir: `$env:CARGO_TARGET_DIR="C:\pt-build"`.

### macOS 11+ (Apple Silicon)

```sh
cargo build --release
./target/release/power-tracker install
```

`install` creates `~/Applications/Power Tracker.app`, adds a login item (LaunchAgent), and starts it. Live watts show in the menu bar.

### Other commands

```sh
power-tracker report      # print today / month / projected bill
power-tracker uninstall   # stop and remove auto-start (keeps history)
power-tracker bundle DIR  # macOS: build "Power Tracker.app" into DIR
```

## How it measures

| Part | Windows | macOS (Apple Silicon) |
|---|---|---|
| CPU | Estimated from CPU load | Measured (IOReport energy counters) |
| GPU | Measured (NVIDIA NVML) | Measured (IOReport) |
| Rest of system | Fixed estimate | Measured: whole-Mac power (SMC) minus CPU and GPU |
| Monitor | Estimate, standby after display timeout | Built-in display is included in the measurement; external monitor is an optional estimate |
| Per app | CPU power split by each app's CPU time; GPU power split by Windows per-app GPU usage | CPU power split by each app's CPU time |

No admin rights are needed on either platform.

**Auto-detect:** on first start, the app reads your CPU model (and looks up its rated power), whether it's a desktop or laptop, your screen sizes, and your GPU's measured idle watts, then sets the estimates from them. Run it again any time from **Settings → Auto-detect my hardware**. You can still edit every value by hand; a plug-in watt meter is the best way to calibrate them.

## Privacy

Everything stays on your computer. The dashboard is served only on `127.0.0.1` and rejects requests from other sites.
