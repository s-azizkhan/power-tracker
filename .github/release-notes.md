Track how much electricity your computer uses, which apps use it, and what it costs you.

## Downloads

| File | For |
|---|---|
| `PowerTracker-windows-x64.exe` | Windows 10/11 (x64) |
| `PowerTracker-macos-arm64.zip` | macOS 11+ on Apple Silicon (M1 and later) |

## Install

**Windows:** double-click `PowerTracker-windows-x64.exe`. It installs itself to `%LOCALAPPDATA%\PowerTracker`, starts at login, adds Start menu and Desktop shortcuts, and opens. You can delete the download afterwards. Windows may show a SmartScreen warning because the app isn't signed: click **More info → Run anyway**.

**macOS:** unzip, then clear the download flag once (the app isn't notarized) and open it:

```sh
xattr -dr com.apple.quarantine "Power Tracker.app"
open "Power Tracker.app"
```

It installs itself to `~/Applications`, adds a login item, and shows live watts in the menu bar.

To upgrade, run a newer download the same way. Your history and settings are kept.

## What it does

- Live watts split into CPU, GPU, rest of system and monitor
- Energy and cost per app, live and over time
- Today, this month, expected monthly bill, monthly history
- Any currency and your own price per unit
- History kept on your computer across restarts

On Apple Silicon, CPU, GPU and whole-Mac power are measured by macOS. On Windows, GPU power is measured (NVIDIA) and the rest is estimated; tune the estimates in Settings.
