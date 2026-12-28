# macshell-rs

[MacShell](https://github.com/0-ss/MacShell), the macOS-like desktop shell for Hyprland, rewritten in Rust. No Qt and no Quickshell
at run time: Wayland directly, OpenGL ES for the glass, and the processor when there is no usable graphics chip.

![Control Center, widgets and Dock](docs/img/control-center.jpg)

![Spotlight](docs/img/spotlight-search.jpg)

This is an unofficial port. The design, the behaviour, the shaders it started from and the assets it loads are the work of
[0-ss (Rickky)](https://github.com/0-ss) and the MacShell contributors. It follows MacShell 0.4.3.

## What is there

Menu bar with its menus and popovers, Control Center, notifications, Dock, Spotlight (apps, files, clipboard, emoji), window
switcher, volume display, wallpaper picker, screenshots and recording, Settings, desktop widgets, Clock, About.
MacShell's own settings files are used, so both can be exchanged for each other at any time.

Measured on one laptop (Intel Raptor Lake-P, 1920x1080), hidden test sessions:

| | MacShell | macshell-rs |
|---|---|---|
| Memory (PSS) | 358 to 410 MB | 47 to 62 MB |
| Processor, everything closed, a 60 fps video on the screen | 23 ms/s | 10 ms/s |
| Processor, Control Center open over the video | 180 ms/s | 153 ms/s |
| Graphics chip, the same | 75 ms/s | 86 ms/s |

## What you need

- Hyprland with a Lua configuration (written and used with 0.57)
- MacShell, installed and working: its font, logo, translations and scripts are loaded from `~/.config/quickshell/MacShell`
- a recent Rust (built with 1.101) and `python3`
- the programs MacShell uses as well, such as NetworkManager, BlueZ, `awww`, `grim`, `wl-clipboard`, `cliphist`, `ffmpeg`

## Installing

    cargo build --release --bin macbar-rs
    ./install.sh              # takes MacShell's place, now and at every login
    ./install.sh uninstall    # MacShell again

`install.sh` copies your settings to `~/Backups` first. It expects MacShell's autostart line and key bindings in
`~/.config/hypr/hyprland.lua`; if it can't find them it leaves that file as it was and stops. If macbar-rs keeps crashing right after the start,
the original MacShell takes over.

`./trial.sh 10` tries it for ten minutes without installing anything.

## Known limits

- Used on one computer with one display so far; other graphics chips and several displays are untested
- The "dynamic" appearance takes 6:30 to 18:30 for the day instead of the real sunrise and sunset
- Updates of MacShell don't arrive here by themselves

How it is built, how it is compared with the original and what differs on purpose: [docs/NOTES.md](docs/NOTES.md).

## Licence

MIT, as MacShell; see [LICENSE](LICENSE). `protocols/` comes from hyprland-protocols and carries its own licence.
