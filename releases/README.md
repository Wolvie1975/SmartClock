# Smart Clock Releases

This directory holds prebuilt packages for installing **Smart Clock** on Fedora (`.rpm`), CachyOS / Arch Linux (`.pkg.tar.zst`), and Windows (`-setup.exe`) without needing to install Rust or build from source on the target machine.

## Fedora (`.rpm`)

### Install

From this directory (or passing the path to the `.rpm` file):

```bash
sudo dnf install ./smart-clock-*.rpm
```

Using `dnf install` automatically resolves any required runtime shared libraries (such as `alsa-lib`, `fontconfig`, `freetype`, `libxkbcommon`, `wayland`, etc.).

Once installed:
- Launch **Smart Clock** from the GNOME app menu (press `Super` and search for "Smart Clock").
- Right-click the app icon and choose **Open in a Window** to run with `--windowed`, or run `smart-clock --windowed` from a terminal.
- Other CLI flags: `--idle-minutes N` (supports fractions, e.g. `0.25` for 15 seconds).
- `--monitor NAME` opens full-screen on one screen. NAME is an output name such as `eDP-1` or `DP-2` (a unique prefix is enough), or `internal` for a laptop or handheld's built-in panel. The names found are logged at startup.
- `--windowed --size 1280x800` opens a window at that size (handy for previewing the Steam Deck layout).

## Steam Deck (docked, Fedora)

On a Steam Deck, Smart Clock now opens on the Deck's built-in screen by default in the Deck layout. Use **Settings → DISPLAY → OPEN ON**, or right-click the app icon and choose **Open on Main Screen**, to put it on an external monitor.

## Upgrade

To upgrade an existing installation to a newer `.rpm`:

```bash
sudo dnf upgrade ./smart-clock-*.rpm
```

## Uninstall

To remove the application:

```bash
sudo dnf remove smart-clock
```

Uninstalling the RPM removes the binary, desktop entry, and icon. Your user data (timers, reminders, countdowns, and settings) in `~/.local/share/smart-clock/` is preserved. To remove user data as well:

```bash
rm -rf ~/.local/share/smart-clock/
```

## CachyOS / Arch Linux (`.pkg.tar.zst`)

### Install or upgrade

From this directory (or passing the path to the `.pkg.tar.zst` file):

```bash
sudo pacman -U ./smart-clock-*.pkg.tar.zst
```

Using `pacman -U` installs any required runtime libraries (`alsa-lib`, `fontconfig`, `freetype2`, `libspeechd`, `libxkbcommon`, `libxkbcommon-x11`, `wayland`, etc.) and updates the desktop entry and icon caches via pacman hooks.

- Optional runtime packages: `speech-dispatcher` (spoken replies), `pipewire-alsa` (PipeWire audio), `gnome-keyring` or another Secret Service keyring (API keys and tokens), `xdg-utils` (Google Tasks sign-in), and `ollama` (local AI).
- Google Calendar uses GNOME Online Accounts (`org.gnome.OnlineAccounts`), so it is only available on GNOME desktops. Google Tasks works on any desktop via browser OAuth.

### Uninstall

```bash
sudo pacman -R smart-clock
```

Your user data in `~/.local/share/smart-clock/` is preserved.

### Building a new CachyOS / Arch package

From the repository root (requires `base-devel`, `rust`, `cmake`, `clang`, and the runtime libraries):

```bash
./scripts/build-arch-pkg.sh
```

## Windows

Run `smart-clock-<version>-setup.exe`. It installs for your user without admin rights (choose "all users" in the first dialog if you want), adds **Smart Clock** and **Smart Clock (in a Window)** to the Start menu, and can add a desktop icon and start the clock at sign-in.

- Data (timers, reminders, countdowns, settings) lives in `%APPDATA%\smart-clock\`; API keys and passwords go in Windows Credential Manager. Uninstalling (Settings → Apps) keeps both.
- Google Calendar comes from GNOME Online Accounts, so it is not available on Windows. Google Tasks works.
- Local AI needs [Ollama for Windows](https://ollama.com/download) running.
- On a Steam Deck running Windows, Smart Clock opens on the Deck's built-in screen in the Deck layout, as on Linux. `--monitor` takes Windows display names such as `\\.\DISPLAY1`, or `internal`.

To build a new installer, from the repository root in PowerShell. It needs Rust, Inno Setup 6, and (for voice) Visual Studio 2022 Build Tools with "Desktop development with C++", CMake and LLVM:

```powershell
winget install JRSoftware.InnoSetup Kitware.CMake LLVM.LLVM
```

These are only needed on the machine that builds the installer; the app itself needs none of them. For everyday `cargo` builds, run `. .\scripts\windows-build-env.ps1` once per terminal first.

```powershell
.\scripts\build-windows-installer.ps1
```

## Building a new RPM

From the repository root (requires `cargo-generate-rpm` and the build `-devel` packages listed in `INSTALL.md`):

```bash
./scripts/build-rpm.sh
```
