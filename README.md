# Inglorious

**A tiny, open-source replacement for Glorious CORE, for Glorious Mice on Windows and Linux.**

Change DPI, polling rate, lift-off distance, motion sync and debounce from a clean
app that sits in your system tray. Now completely rewritten from `egui` to **Slint**
(software-rendered), cutting memory usage from **50–90+ MB down to just 5–8 MB** —
and packaged with a Windows installer. No account, no 500 MB Electron app, no
background services.

![Inglorious screenshot](docs/screenshot.png)

## Why

Glorious CORE is huge, slow to open, and changing DPI takes way too many clicks.
Inglorious talks to the mouse directly over USB HID (the same commands CORE sends)
and opens instantly.

## Features

- **DPI stages:** 1–6 per profile, 100–26,000 DPI, with a slider, an exact-value box,
  one-click presets and per-stage colours
- **3 onboard profiles:** edit any of them and switch the active one
- **Performance:** polling rate (125–1000 Hz), lift-off distance, motion sync, click debounce
- **Lighting:** effect, colour, speed and brightness (Model O Wireless, O Classic Wireless, Model I, Model I 2 wired and wireless, and the wired Model D / O with Off, Glorious, Wave, Breathing and Solid; other mice have no lighting setting yet). Written to all profiles
- **Updates:** one check against the latest GitHub release at launch; tray menu → "Check for updates on launch" turns it off. It only offers the download page, nothing installs itself
- **Device:** battery level and charging state, sleep timeout, firmware versions (Model I family: USB release number)
- **Reads the real settings back from the mouse.** CORE only shows what it last sent.
- **System tray:** close the window and it stays running in the tray. The tray menu switches profiles,
  and hovering over the tray icon shows the current DPI and battery.
- **Start with Windows** (optional), launching quietly to the tray
- **Command-line tool** (`gdpi`) for scripts and hotkeys
- The highlight colour follows the colour of your active DPI stage
- Hover over any setting for a plain-English explanation

## Supported devices

| Device | Status |
|---|---|
| Model D2 Pro Wireless (1K), dongle and cable | ✅ Tested |
| Model O Wireless (VID `258a`, PID `2022` dongle / `2011` cable) | 🧪 Added, hardware testing welcome (thanks [@sartorisjohn](https://github.com/sartorisjohn)) |
| Model O Classic Wireless (VID `3794`, PID `a101` dongle / `a100` cable) | ✅ Confirmed (USB-C tested, dongle added — thanks [@rodncrr](https://github.com/rodncrr)) |
| Model D, wired (VID `258a`, PID `0033`) | ✅ Confirmed on hardware |
| Model O / O-, wired (VID `258a`, PID `0036`) | 🧪 Added, untested on hardware |
| Model I, wired (VID `22d4`, PID `1503`) | 🧪 Added, untested on hardware. Edits the active profile only. "Sleep after" is the LED sleep timer |
| Model I 2, wired (VID `320f`, PID `831a`) | 🧪 Added, untested on hardware. Can't report settings: the first change replaces the mouse's DPI, polling, debounce and lift-off with the values shown |
| Model I 2 Wireless, cable and dongle (VID `093a`, PID `821a` cable / `821d` dongle) | 🧪 Added, untested on hardware. Same limits as the Model I 2 wired. Bluetooth isn't supported |
| Model O 2 Pro, Series One/Two Pro and other "Pro Wireless" mice | ❓ Probably the same protocol, but not supported yet ([help wanted](#adding-another-mouse)) |

Windows 10/11, 64-bit, or Linux (see below).

## Install

Linux users: see [Linux](#linux).

1. Download **`Inglorious-Setup-*-x64.exe`** (Windows installer, includes `gdpi.exe` and optional Start with Windows) — or download standalone `inglorious.exe` / `gdpi.exe` — from [**Releases**](../../releases/latest).
2. Run the installer (or run `inglorious.exe` directly).
3. **Quit Glorious CORE** (and ideally remove it from startup). It talks to the mouse in
   the background and can overwrite your settings when it starts.

> Windows SmartScreen may warn about an unrecognised app because the exe isn't
> code-signed. Click **More info → Run anyway**, or build it yourself (below). Release
> binaries are built from this source by GitHub Actions; you can check the
> workflow run for any release.

## Linux

Build and install from source (needs [Rust](https://rustup.rs) 1.89+, a C compiler,
`pkg-config`, `libudev` and `fontconfig`):

```
./packaging/install.sh
```

No Rust needed with a release: download `Inglorious-Setup-*-x64.run` from
[**Releases**](../../releases) and run `sh Inglorious-Setup-*-x64.run` (add `--uninstall` to
remove it). `inglorious-linux-x64.tar.gz` holds the same files; unpack it and run `./install.sh`.

It puts `inglorious` and `gdpi` in `~/.local/bin`, adds a menu entry, and (with `sudo`)
installs a udev rule so your user can talk to the mouse. `./packaging/install.sh --uninstall`
removes everything.

The differences from Windows: the toggle reads **Start on login** (an XDG autostart entry),
and the tray icon needs a desktop with StatusNotifierItem support (KDE has it; GNOME needs
the AppIndicator extension). Without a tray, closing the window quits.

## Using it

- Edit anything, then press **Apply** (or **Ctrl+S**) to write it to the mouse.
  **Revert** throws away your edits, and **Reload** re-reads the mouse.
- Click a stage's ring to switch to that stage right away.
- Closing the window keeps Inglorious running in the tray. To exit, right-click the tray icon and choose **Quit**.
- **Start with Windows** is a toggle at the bottom of the window (it's also in the tray menu).

## Command line

```
gdpi                              show all settings
gdpi dpi 1600                     set the active stage's DPI
gdpi stages 400 800 1600 3200 --active 2
gdpi stage 3                      switch to stage 3
gdpi profile 1                    switch to profile 1
gdpi poll 1000                    125 | 250 | 500 | 1000
gdpi lod low|high
gdpi motionsync on|off
gdpi debounce 4                   0–16 ms
gdpi sleep 10 | never             minutes
gdpi lighting rainbow --brightness 60
gdpi lighting solid --color ff8800 --speed 50
gdpi -p 3 dpi 800                 edit profile 3 instead of the active one
```

Example output:

```
Glorious Model D2 Pro  ·  Wireless  ·  firmware mouse 1.0.8.0 / dongle 1.0.8.0
Battery   97%
Sleep     7 min

* Profile 1   DPI [800]  1600  3200
              poll 1000 Hz  ·  lift-off high  ·  motion sync on  ·  debounce 0 ms
```

`inglorious.exe --tray` starts hidden in the tray, and `inglorious.exe --autostart on|off` sets the startup entry.

## Build from source

Requires [Rust](https://rustup.rs) with the MSVC toolchain (Visual Studio Build Tools).

```
git clone https://github.com/jerkin-it/Inglorious
cd Inglorious
cargo build --release
```

The binaries end up in `target/release/`.

## How it works

No kernel driver is involved. The mouse's settings are changed with ordinary HID
*feature reports* to its vendor-specific interface, which any user-mode program can
send. The protocol came from Glorious CORE (an Electron app, so the device logic is
readable JavaScript) and was confirmed on hardware. Every command is documented in
[docs/PROTOCOL.md](docs/PROTOCOL.md).

| File | Purpose |
|---|---|
| `src/lib.rs` | Protocol library: opens the device, reads and writes every setting |
| `src/main.rs` | The GUI backend ([Slint](https://slint.dev)) |
| `ui/main.slint` | Declarative Slint UI layout and widgets |
| `src/tray.rs` | Tray icon and menu |
| `src/platform/` | The only OS-specific code (Windows, Linux) |
| `packaging/`, `inglorious.iss` | Linux and Windows installers |
| `src/bin/gdpi.rs` | Command-line tool |

### Keeping platforms in step

Windows and Linux are built from the same code. Mice, protocol, window and tray menu are
each written once; only `src/platform/` differs. If something there needs a new function,
add it to both files (the list is at the top of `src/platform/mod.rs`). CI builds and tests
both on every push, and a `v*` tag releases both. To bump the version, change `Cargo.toml`
and `inglorious.iss` (a test fails if they differ).

## Adding another mouse

If you have another Glorious "Pro Wireless" mouse, the protocol is probably the same
with a different USB product ID. To help add it:

1. Find your mouse's VID and PID (Device Manager → the mouse → Details → Hardware Ids).
2. Open an issue with the IDs and the output of `gdpi status` if it happens to work.
   To try it, add the PID in `src/lib.rs`.

Pull requests are welcome.

## FAQ

**Will this brick my mouse?** It only sends the same configuration commands
Glorious CORE sends, never firmware updates. Settings are stored on the mouse, so
anything can be changed back with Inglorious or CORE.

**Do I still need Glorious CORE?** Only for firmware updates.

**RGB?** It should! The D2 Pro has no RGB lighting so I haven't been able to test on my end. Stage colours are set to match and they pull from what CORE stores.

## Related projects

**Looking for a Glorious CORE alternative for keyboards?** Check out [**INGLORIOUS Advanced**](https://github.com/LatroX-dev/INGLORIOUS-Advanced): an open-source replacement for wired Glorious keyboards built on custom QMK firmware, with per-key lighting, 4 layers, macros, custom knob controls, and everything running onboard with the app closed.

## Disclaimer

Inglorious is an independent project. It is not affiliated with, endorsed by, or
supported by Glorious LLC. "Glorious", "Model D", "Glorious CORE" and related names are
trademarks of their respective owners. Use at your own risk.

## License

[GNU AGPL-3.0](LICENSE)
