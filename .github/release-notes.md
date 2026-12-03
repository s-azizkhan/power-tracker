Track how much electricity your computer uses, which apps use it, and what it costs you.

## Downloads

| File | For |
|---|---|
| `PowerTracker-windows-x64.exe` | Windows 10/11 (x64) |
| `PowerTracker-macos-arm64.zip` | macOS 11+ on Apple Silicon (M1 and later) |

## Install

**Windows:** run this once from the download folder. It copies the app to `%LOCALAPPDATA%\PowerTracker`, starts it at login, and adds Start menu and Desktop shortcuts.

```powershell
.\PowerTracker-windows-x64.exe install
```

**macOS:** unzip, then run these once. The app isn't notarized, so the first line clears the download flag.

```sh
xattr -dr com.apple.quarantine "Power Tracker.app"
"Power Tracker.app/Contents/MacOS/power-tracker" install
```

This installs to `~/Applications`, adds a login item, and shows live watts in the menu bar.

## What it does

- Live watts split into CPU, GPU, rest of system and monitor
- Energy and cost per app, live and over time
- Today, this month, expected monthly bill, monthly history
- Any currency and your own price per unit
- History kept on your computer across restarts

On Apple Silicon, CPU, GPU and whole-Mac power are measured by macOS. On Windows, GPU power is measured (NVIDIA) and the rest is estimated; tune the estimates in Settings.
