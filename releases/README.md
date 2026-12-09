# Smart Clock RPM Releases

This directory holds `.rpm` packages for installing **Smart Clock** on Fedora (and compatible RPM-based Linux distributions) without needing to install Rust or build from source on the target machine.

## Install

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

To keep the clock on the Deck's own screen while an external monitor is the main display, right-click the app icon and choose **Open on Built-in Screen**. To make that the default launch, copy the desktop entry and change its `Exec` line:

```bash
mkdir -p ~/.local/share/applications
sed 's|^Exec=/usr/bin/smart-clock$|Exec=/usr/bin/smart-clock --monitor internal|' \
  /usr/share/applications/smart-clock.desktop > ~/.local/share/applications/smart-clock.desktop
```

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

Uninstalling the RPM removes the binary, desktop entry, and icon. Your user data (alarms, timers, reminders, settings, and cached news) in `~/.local/share/smart-clock/` is preserved. To remove user data as well:

```bash
rm -rf ~/.local/share/smart-clock/
```

## Building a new RPM

From the repository root (requires `cargo-generate-rpm` and the build `-devel` packages listed in `INSTALL.md`):

```bash
./scripts/build-rpm.sh
```
