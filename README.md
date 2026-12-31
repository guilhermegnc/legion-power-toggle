# Legion Power Toggle

A lightweight, resident Windows app written in Rust (native, no runtime, a single `.exe`) to cycle your laptop's power mode (Quiet / Balance / Performance) via `llt` (Legion Toolkit CLI), with a global hotkey and a custom iOS-style toast notification: rounded corners, soft shadow, subtle glass gradient, and smooth fade/slide transitions.

No console, no visible window, no need to keep any folder open: it lives in the system tray and responds to the hotkey at any time, including right after boot.

## Why Rust

For a daemon that stays resident at all times and needs to wake up instantly on a global hotkey, you want a native binary with no GC, no runtime startup cost, only a few MB of RAM usage, and a disk footprint of a few hundred KB. Rust with direct Win32 bindings (via `windows-sys`, without heavy dependencies) delivers exactly that — over Go (larger runtime + GC) or Python (an entire resident interpreter).

## Features

- **Global hotkey** (default `Ctrl+Alt+P`, configurable) — works anywhere on Windows, even when another app has focus.
- **Custom toast**, hand-drawn in premultiplied ARGB (no GDI+, no external images): approximated blurred shadow, rounded corners, glass border, mode-colored accent dot, and smooth fade/slide animations.
- **Tray icon** reflecting the current mode (blue = quiet, green = balance, orange = performance), with a context menu to pick a mode directly, toggle auto-start, or exit.
- **Single instance**: running the `.exe` again (e.g., from a taskbar shortcut) simply tells the running instance to toggle instead of opening a duplicate.
- **Auto-start with Windows**, so once installed you just press the hotkey.

## 1. Building

You need Rust installed on Windows (the build must run on Windows because of system libraries — `user32`, `gdi32`, `shell32`):

1. Install Rust: https://rustup.rs (accept the default options; it includes the MSVC linker).
2. Open a terminal in the project folder and run:

   ```powershell
   cargo build --release
   ```

3. The resulting binary is `target\release\lpt.exe` — standalone, with no extra DLLs to copy.

## 2. Installing

From PowerShell in the project folder:

```powershell
.\install.ps1
```

This builds (if needed), copies the `.exe` to `%LOCALAPPDATA%\LegionPowerToggle\`, registers auto-start in the Registry (`HKCU\...\Run`), and starts the app. To uninstall everything:

```powershell
.\uninstall.ps1
```

> If you prefer installing manually: copy the `.exe` wherever you like and enable auto-start from the tray icon context menu (right-click the icon).

## 3. Configuration

On first run, the app creates `%APPDATA%\LegionPowerToggle\config.txt`:

```ini
hotkey_mods=ctrl+alt
hotkey_key=P
llt_path=llt
llt_gui_path=
```

- `hotkey_mods`: combine with `+` — `ctrl`, `alt`, `shift`, `win`.
- `hotkey_key`: a letter (`P`) or a function/special key (`F13`, `SPACE`, etc.).
- `llt_path`: leave as `llt` if the Legion Toolkit CLI is on your `PATH`, or provide the full path to the `.exe` (e.g., `C:\Program Files\Lenovo\LegionToolkit\LenovoLegionToolkit.CLI.exe`).
- `llt_gui_path`: path to `Lenovo Legion Toolkit.exe` (the GUI) — used to automatically relaunch it when a mode switch fails because it isn't running. Leave blank to use the default `C:\Program Files\Lenovo\LegionToolkit\Lenovo Legion Toolkit.exe`.

Edit the file and restart the app (exit from the tray menu and launch it again) to apply changes.

## 4. When Legion Toolkit Is Not Running

Power modes are applied by the Legion Toolkit GUI. If it is closed when you press the hotkey, the app:

1. Tries to switch normally and **confirms the change** by reading the mode back;
2. If unconfirmed, **relaunches the Legion Toolkit GUI**, waits for it to initialize (~4s), and retries once;
3. If it still fails, shows an **error toast** (red dot) instead of pretending the switch succeeded, and reverts the tray icon to reflect the actual mode.

The LLT window may briefly appear during this relaunch and then stay minimized to the tray (depending on your LLT settings). To minimize this, enable "Start with Windows" in Legion Toolkit's own settings.

## 5. If `llt` Needs Administrator Privileges

Some Legion Toolkit setups require elevation to switch power modes. Since the default auto-start entry (`HKCU\...\Run`) runs unelevated, if toggling does not work, switch to a Scheduled Task with "Run with highest privileges":

```powershell
$action   = New-ScheduledTaskAction -Execute "$env:LOCALAPPDATA\LegionPowerToggle\lpt.exe"
$trigger  = New-ScheduledTaskTrigger -AtLogOn
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName "LegionPowerToggle" -Action $action -Trigger $trigger `
    -Settings $settings -RunLevel Highest -Force
```

Afterwards, disable auto-start from the tray menu (so it doesn't launch twice) and sign out/back in once.

## 6. Daily Usage

- **`Ctrl+Alt+P`** (or whatever you configured): cycles Quiet → Balance → Performance → Quiet, showing the toast.
- **Left-click the tray icon**: same as the hotkey.
- **Right-click**: choose a specific mode, open toast customization, toggle auto-start, or exit.

### Customizing the Toast

Right-click the tray icon → open toast customization for a live-preview panel: theme (Dark, Light, Night, or a custom color), shape, opacity, blur, refraction, shadow, screen position, and duration. **Test** previews the toast without saving, **Save** (or Enter) writes to `config.txt`, and X or Esc closes and discards changes.

### Command-Line Arguments (Direct Mode Switching)

The `.exe` accepts an optional argument — useful for binding separate shortcuts/hotkeys per mode (via Windows Task Manager, AutoHotkey, PowerToys Keyboard Manager, etc.) instead of just cycling:

```powershell
lpt.exe --toggle        # cycle (same as the default hotkey)
lpt.exe --quiet         # switch directly to Quiet
lpt.exe --balance       # switch directly to Balance
lpt.exe --performance   # switch directly to Performance
lpt -r                  # recreate the tray icon (same as --repair-tray)
```

Running the `.exe` with any of these arguments never opens a second instance: if the app is already running, the command is forwarded to it immediately; otherwise, it launches and applies the requested mode.

## Customizing the Appearance

Everything that shapes the toast is at the top of `src/toast.rs` — card size, corner radius, shadow blur intensity/radius, per-mode colors (in `src/power.rs`, `cor_destaque`), and fade/slide timings. Adjust the constants and run `cargo build --release` again.

## Project Structure

```
src/
  main.rs         hidden window, hotkey, tray icon, context menu, orchestration
  power.rs        llt calls (hidden CreateProcess), mode cycling
  toast.rs        toast rendering (manual ARGB canvas) + animation + tray icon
  config.rs       config.txt and auto-start (Windows Registry)
  settings_ui.rs  live toast customization panel
  util.rs         shared helpers
```

## Known Limitations

- No DPI scaling (the toast has a fixed pixel size — on high-DPI displays it appears proportionally smaller).
