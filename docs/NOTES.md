# Development notes

`macshelld` answers the queries MacShell used to run through `sh`, `hyprctl`, `nmcli`, `bluetoothctl`, `brightnessctl`,
`gsettings` and ImageMagick. The interface stays in QML.

- `./install-daemon.sh` builds, installs to `~/.local/bin` and patches `~/.config/quickshell/MacShell`; it also adds a systemd
  drop-in that patches again after each daily MacShell update
- `./install-daemon.sh uninstall` undoes that
- `./apply.py DIR --check` shows whether the patch still fits
- `macshelld once wifi` (or `bluetooth`, `brightness`, `scheme`, `wallpaper`, `geo`, `hypr monitors`...) prints one answer

If the daemon is missing, crashes or can't answer, `RsProcess.qml` runs the original command.
`grim` (screen tone) and `awww query` (wallpaper) are still started as processes.

## macbar-rs (stage 1 of the full rewrite)

The menu bar strip in Rust, without Qt: `src/bar/`. It reads MacShell's own `settings.json`, font and logo.

- `target/release/macbar-rs --overlay` shows it just under the current bar, without reserving space, to compare them
- `target/release/macbar-rs` runs it as a real bar (reserves its height)
- `target/release/macbar-rs --render out.png 1600 900 1.2` draws it to a picture

Works: app name, workspaces, tray, Bluetooth, volume, keyboard layout, battery, Wi-Fi, clock, automatic text colour,
microphone dot; clicks on workspaces, keyboard layout and tray; wheel on workspaces, volume and layout.
Missing: every menu and popover (Spotlight came with stage 5), notification badge, camera / screen-share dots,
Liquid Glass bar, custom logo, translations other than day and month names.

## Stage 2: the sound popover

`macbar-rs` opens it from the speaker icon. It follows `barStyle` ("liquid" = Liquid Glass, anything else = flat
translucent pane); `--glass` forces Liquid Glass and `--open-volume` opens it at start.

    target/release/macbar-rs --overlay --glass     # second bar under MacShell's, Ctrl+C to stop

- `src/bar/glass.rs`: `liquidglass.frag` on the CPU, and blurs fitted to Qt's MultiEffect
- `src/bar/panel.rs`: layout, sliders, animation, hit testing
- `src/bar/sources.rs`: PulseAudio devices, app streams and commands

Known difference: the glass shows a snapshot taken when the popover opens; the original keeps following the windows behind it.

Comparing with the original: `tests/reference/make.py` builds a Quickshell config that renders the original popover,
frozen, to a PNG; `macbar-rs --render-panel OUT.png BACKDROP.ppm LIQUID OPEN_T [HOVER PRESS]` renders this one.
The ignored test `audio_commands_reach_the_server` needs a stream:
`pacat --playback --property=application.name=macbar-test /dev/zero`.

## Stage 3: the other bar popovers

Menus (Apple, app, File ... Help), tray menus, keyboard layouts (right click), calendar, Wi-Fi with password entry, Bluetooth.
`--open NAME` opens one at start: volume, keyboard, calendar, wifi, bluetooth, tray, apple, app, file, edit, view, window, help.

- `src/bar/list.rs`: rows, drawing operations, click zones and actions; `src/bar/net.rs`: nmcli / BlueZ
- Menu entries that need the shell (Search, About, Settings, screenshots, clipboard) are done in-process, no `qs` any more.
  View > Dark Mode switches light/dark directly (bar and Dock, as `setAppearance`); Window > "Move to Next Monitor"
  appears only with more than one monitor.

Not there yet: the glass knob of a held switch, translations, the closing animation when jumping from one popover to another.

## Stage 4: Control Center and notifications

    target/release/macbar-rs --overlay --open cc          # also cc-edit, cc-wifi, cc-bluetooth, notif
    dbus-run-session -- target/release/macbar-rs --overlay --notifications   # test popups on a bus of their own

- `cc.rs`: the Control Center (layout, tiles, edit mode, opening); `control.rs`: what its controls do
- `notes.rs`: the `org.freedesktop.Notifications` server; `notif.rs`: popups, notification centre, dust effect
- With `--overlay` settings are not saved, notifications are not received (unless `--notifications`) and Game Mode is
  passed on to MacShell, so both can run side by side
- Only one program can receive notifications. While dunst (or MacShell) owns the name, this one waits for it.
- `tests/reference/make_cc.py` renders the original Control Center and three cards; `macbar-rs --render-cc OUT.png
  BACKDROP.ppm OPEN_T` renders these. Mean difference of the Control Center: 1.6 of 255 open, 1.4 half open.
- Not tried with a real pointer: clicks, dragging controls, sliders, closing and clearing cards.

## Stage 5: volume display, Spotlight, window switcher

- `osd.rs`, `spot.rs` (window) + `find.rs` (results) + `apps.rs` (applications, icons), `switch.rs`, `morph.rs`, `ipc.rs`
- Key bindings call `macbar-rs call TARGET FUNCTION` (list in `ipc.rs`); exit code 1 when no bar runs, so a fallback can follow `||`
- `--open spotlight|apps|files|actions|clipboard|emoji|switcher|osd` shows them without taking the keyboard
- `--overlay` deletes nothing from the clipboard history and saves nothing
- Compare with the original: `tests/reference/make_spot.py` and `macbar-rs --render-spot`
- Different on purpose: a quick Alt+Tab released before the switcher has the keyboard still switches;
  equally good search results are in alphabetical order (the original's order is arbitrary)
- `cargo build --profile quick` builds in seconds for trying things out

## Stage 6: wallpaper picker, screenshots

- `wall.rs` (setting wallpapers, light/dark pairs, restoring at login, the picker), `shot.rs` (screenshots), `field.rs`
  (text field shared with Spotlight), `scripts/` (shell parts taken unchanged from MacBar.qml)
- `macbar-rs call wallpapers toggle|open|close|set PATH|appearance auto|light|dark|dynamic`,
  `macbar-rs call screenshot region|screen|window`; File menu: Start / Stop Screen Recording
- `--open wallpapers|screenshot` shows them without taking the keyboard; a part marked that way is not stored
- With `--overlay` a chosen wallpaper is passed on to MacShell and favourites are not saved. `call screenshot` does take pictures.
- Compare: `tests/reference/make_wall.py` and `macbar-rs --render-spot OUT.png wallpapers FOLDER [SELECTED]` or
  `screenshot SCREEN.ppm [sel]`. Mean difference of the capture view: 0.1 to 0.2 of 255.
- Different on purpose: WebP pictures are shown even without Qt's WebP plugin; the looping preview of a video plays
  (the original has the code but never fills in the path); a screenshot from the menu waits until the menu is gone
- Missing: "dynamic" always counts 6:30 to 18:30 as day until the weather widget knows sunrise and sunset; the settings
  that belong to the settings window
- Not tried with real input: typing, clicks, dragging an area, the folder dialog; no real wallpaper was set and nothing recorded

## Stage 7: the Dock

- `dock.rs` (contents, layout, pointer, menus, drawing), `docks.rs` (surfaces, Hyprland events, what a click does),
  `watch.rs` (pictures of windows for the glass, ext-image-copy-capture). Reads `~/.config/macdock/settings.json` and `pinned.json`.
- `--overlay --open dock|dock-hover|dock-menu|dock-trash` shows it 130 px above the real one; pinned apps are not saved then,
  but clicks do start and focus things. `MACBAR_DEAF=1` lets the pointer through, for measuring.
- Compare: `macbar-rs --render-dock OUT.png rest|hover|label|menu|trash flat|liquid [APP]` prints the contents as JSON,
  `tests/reference/make_dock.py` renders the original with the same. `TINT=1` for both: coloured icons.
  Mean difference of the background: 1 to 3 of 255 with liquid glass, 0 to 0.2 flat (edges 2.5 to 4.6). Icons: 2 to 14, from another
  way of scaling; two SVG icons with embedded pictures differ a lot, because Qt draws only their outline.
- Cost: 5 to 7 ms/s of processor time with nothing changing under it, about 280 ms/s while a window under it changes all the
  time (830 with a menu open), 10 ms for each frame while magnifying. The original leaves this work to the graphics chip.
- Different on purpose: at most 30 pictures per second behind the glass; a video wallpaper shows its still picture there;
  the grain of the glass stays where it is while the Dock gets wider.
- Missing: minimising effects.
- Pointer flows (clicks, menus, reordering, pulling out, hiding) are covered by tests with a simulated pointer. Not tried for
  real: dragging a window out, emptying the trash, saving pinned apps, auto-hide in place of the original.

## Stage 8: the Settings window

- `panes.rs` (the 22 pages, what their controls do), `prefs.rs` (sidebar, controls, pointer, keyboard, drawing, saving),
  `prefwin.rs` (the Wayland window), `lang.rs` (the original's translations), `widgets.rs` (grid of the desktop widgets)
- `macbar-rs call settings open|toggle|pane NAME`; open and toggle go to General, as in shell.qml; the Dock's
  "Settings…" keeps the last page. Also from the Apple menu and Spotlight
- Only changed keys are written, 0.4 s after the last change; a damaged file is left alone
- `--overlay --open settings[-PANE]` tries it out: nothing is saved, and locking, display modes, power profile, pinned apps
  and clearing notifications are refused. Volume, brightness, Wi-Fi, Bluetooth and choosing a wallpaper are real even then.
- Compare: `macbar-rs --render-prefs OUT.png PANE [W H SCROLL]` prints its data as JSON, `tests/reference/make_prefs.py` renders
  the original with the same. Mean difference of a page: 1 to 3 of 255, mostly from the smoothing of text and icons.
- `examples/pointer.rs` is a mouse for a compositor of its own. With it: clicking, scrolling, typing in the search, moving,
  resizing, full screen, closing. 0 % processor and 32 MB while open and idle; a frame takes 8 to 12 ms (scrolling about 5).
- Different on purpose: WebP wallpapers are shown; display modes keep the current scale (the original resets it to 1)
- Missing: "Liquid Glass bar", "Real-time glass" of the menu bar and "Animated wallpaper
  in glass" are only stored; other parts of the shell stay in English; the tiles of the lock screen's clock use one font
- Not tried for real: saving over the user's own files, changing displays, input devices, power profile, network, resetting
- Opening it runs MacShell's own `check-update.sh`, which asks GitHub, as the original does

## Stage 9: the graphics chip

- `gpu.rs` (OpenGL ES 3 through the system's libEGL and libgbm, loaded at run time; no new crates), `shaders/`, `canvas.rs`
- The Dock is drawn by the chip completely; windows behind it are copied by the compositor straight into graphics memory and
  compared there. Popovers, Control Center, popups, volume, Spotlight, switcher and wallpaper picker: text and shapes still by
  the processor, glass, blur, fading and scaling by the chip. Bar, Settings and screenshots: by the processor as before.
- Without a usable chip, or when it fails while running, the processor takes over. `MACBAR_NO_GPU=1` forces that,
  `MACBAR_FAIL=open|capture|draw` pretends a failure. All three were tried, `draw` with a panel open.
- Processor time, chip against processor (hidden compositor, Intel Raptor Lake-P):
  Dock with a video under it 72 / 690 ms/s, with its menu open too 90 / 1757; magnifying 56 / 421 ms/s; idle 5 to 10 either way.
  Opening: Control Center 89 / 587 ms, Spotlight 108 / 332, applications 217 / 839, wallpapers about 500 / 1119 (the rest is
  decoding the pictures).
- Memory: about 45 to 51 MB (PSS) instead of 18 to 23; 163 to 171 MB RSS, mostly driver libraries shared with other programs.
- Compare: `GPU=1` with `--render-panel`, `--render-cc`, `--render-spot` (`BACK=screen.ppm` for the glass) or `--render-dock`.
  The panels differ from the processor's pictures by at most 6 of 255.
- Not tried: other graphics chips, several of them in one computer, several displays, suspend

## Stage 10: desktop widgets

- `cards.rs` (weather, calendar, clock, player with lyrics, picture), `desktop.rs` (their surfaces, "Edit on Desktop"),
  `weather.rs` (place from ipwho.is, forecast from open-meteo), `lyrics.rs` (LRCLIB, then MacShell's `genius-lyrics.py`)
- `macbar-rs call widgets edit true|false`, `call widgets refresh`; settings stay in `~/.config/macwidgets/settings.json`
- `--overlay --open widgets` or `widgets-edit` tries them out without saving; `--save` allows saving, for a copy of the settings
- Every widget has a small surface of its own; one large one takes over while editing. Where the chip draws, the clock only
  redraws the ticks that changed and the scrolling line is a picture that is moved.
- Processor time with four widgets (hidden compositor): clock running 27 ms/s, title scrolling too about 45 to 60; the original
  111 and 106. Covered by a window 8 to 23. Without the chip about 250 while scrolling.
- Compare: `macbar-rs --render-widget OUT TYPE STYLE SIZE SCALE dark|light WALL.ppm X Y [COVER|- FLAGS]` (`GPU=1`: the chip),
  `tests/reference/make_widget.py` renders the original. Mean difference 0.5 to 3.7 of 255, mostly the smoothing of text;
  chip against processor at most 5. The blur of the lyrics is slightly wider than in the original.
- Tried with a pretend player, canned network answers and a copy of the settings: buttons, seeking, lyrics, moving, removing,
  adding, resizing, a change of the file from outside, losing the chip.
- Not tried: the real network services, "Choose Image…", several displays, suspend


## Stage 11: the Clock app and "About This Linux"

- `clock.rs` (alarms, timer, stopwatch, cities, ringing), `clockwin.rs` (the four pages, the sheets, the banner), `about.rs`,
  `appwin.rs` (their windows). State stays in `~/.config/macshell/clock.json`, as MacLock and the original read it.
- `macbar-rs call clock open|tab world|alarms|stopwatch|timers|stop|snooze`, `call about open|close|toggle`
- Next to MacShell (`--overlay`) alarms are MacShell's business: they only ring here with `--open clock[-TAB]`, without sound,
  and are only saved with `--save`, which is for a copy of the settings.
- While stopwatch or timer run, only the figures and the ring are drawn again. Stopwatch running, before the last changes:
  365 ms/s in a window over the whole screen; now 156. Closed: 2.
- Compare: `macbar-rs --render-app OUT about|banner|TAB dark|light [STATE.json city|alarm|edit|- UNIX_MS]` (`H12=1`: 12 hours),
  `tests/reference/make_clock.py` renders the original. 48 pictures, mean difference 0.3 to 3.7 of 255.
- An unknown option now ends the program. Before, it started a second bar over the first one.
- Not ported because nothing in MacShell 0.4.3 uses it: `MinimizeFx.qml` is never created, `WindowBar.qml` waits for a property
  that does not exist.
- The sounds (`~/.local/share/sounds/macshell/alarm.wav`, `timer.wav`) are made by MacShell's `macshell-make-sounds.py`;
  without them alarms are silent, as in the original.
- Not tried: the sound itself, `call clock` and `call about` from outside, alarms after suspend, several displays

## The rest of shell.qml's IPC

- `macbar-rs call notifications open|close|clear|dismiss ID`: open on the focused monitor (at the bell, or 60 px from the
  right without it); `open` while open closes, like the original's `openPop`. `clear` turns the cards to dust when the
  centre is open, otherwise they go at once. `dismiss` lowers the unread count by one, as the original does.
- `macbar-rs call gaming toggle|on|off`: `off` also forgets a detected game. Next to MacShell it is passed on to it.
- `macbar-rs call glass captures true|false`: the Dock's "Live window capture", saved in `macdock/settings.json`.
- The only `qs -c MacShell ipc call` left is `macshell()` in `main.rs`, used only with `--overlay` (wallpaper, Game Mode),
  so the trial and MacShell don't disagree.
- With `--overlay` the Control Center's Dark Mode no longer runs `gsettings` (it changed the real colour scheme).
- MacLock's `notifications dismiss` and `clock stop|snooze` go through `macshell-call` once installed.
- Tried live (nested Hyprland, copied settings, stub `qs`/`gsettings`/`awww`): `settings pane wifi` then `open` lands on
  General, `toggle` closes and reopens on General; notifications open, dismiss, clear with dust and without the centre,
  open twice closes; gaming on/toggle/off and glass captures written to the copies; View > Dark Mode both ways (bar,
  Dock, widgets, gsettings); with `--overlay` gaming and wallpaper go to `qs` and nothing is saved.
- Not tried: "Move to Next Monitor" (one monitor only), the original side by side for these calls.

## Trial in place of MacShell

- `./trial.sh [MINUTES]` (10): copies the settings to `~/Backups/macshell-trial-DATE`, stops MacShell, runs the release build and
  brings MacShell back when the time is up, when macbar-rs ends by itself, on Ctrl+C and when the terminal is closed.
- Tried in a nested Hyprland with a separate home: time up, macbar-rs killed, terminal closed. Not tried: the real session, and the
  key bindings with a real keyboard (they are registered, and the same `call` works).

## Different from the original on purpose

- Liquid Glass widgets in light mode: white tint 0.29 + 0.5 x opacity (50 % at 0.42) instead of 0.45 + 0.9 x opacity (83 %), so that
  they still look like glass. Dark mode, the other styles and the Dock are unchanged.

## Popovers changing places

- Opening a popover while another is open: the old one goes on folding away behind it. Menus of the same kind (File, Edit, …) swap at
  once. The old popover is taken out of the picture that the new one's glass is made from (`Behind::uncover`).
- The switches in the popovers (Wi-Fi, Bluetooth, Do Not Disturb) are those of the Settings: they grow while held, turn to glass with
  Liquid Glass and can be dragged.

## Real-time glass

While a popover, the Control Center, Spotlight, the window switcher, a notification popup or the volume display is open, its glass
shows what moves behind it (`src/bar/live.rs`). The picture taken at opening stays as the desktop; where windows were in it, the
wallpaper and the widgets show, and the windows themselves are streamed (`watch.rs`) and laid over it on the graphics chip. The
panel's own text isn't drawn again for that: `canvas::Film` keeps the finished drawing and only changes what is behind the glass.
Every 700 ms the brightness behind the panel decides again between light and dark text.

- **Real-time glass (menu bar)**, `glassRealtime`: keeps pictures of the windows ready while nothing is open.
- Windows behind any glass, the Dock's as well, are pictured up to 60 times a second (`live::EVERY`); nothing
  is drawn while nothing changes there. A window that doesn't change is looked at every 100 ms (`watch::REST`), all of them at once again when
  any window opens, closes or moves.
- For 0.9 s after a window opened, closed or moved (`dock::STIR`) the glass of the Dock and the panels shows the whole workspace
  (`What::Space`, `What::SpacePane`, Hyprland's `workspace-image-capture-source`, in `protocols/`): windows can't be pictured while they change their
  size. Not used all the time because Hyprland draws the whole screen again for each. Without it: the windows one by one.
- **Real-time glass (Dock)**, `glassLive`: off means that the glass waits while windows open and close.
- **Animated wallpaper in glass**, `liveWallGlass`: one ffmpeg plays the 720 px copy (`src/bar/wallfilm.rs`, same cache as the
  original) for the bar, the Dock, the widgets and the panels. It stops when nobody sees it, in Game Mode and when the screen is covered.

The wallpaper picker is live as well. The Settings window has no glass of its own, as in the original: Hyprland blurs what is behind it.
With `glassLive` off the Dock keeps its picture for 1.2 s after a window was opened or closed. Drawn by the processor (no graphics
chip) the panels keep the first picture.

## Installation

- `./install.sh`: copies the settings to `~/Backups/macshell-install-DATE`, installs `macbar-rs`, `macshell-start-rs` and `macshell-call`
  to `~/.local/bin`, changes the autostart and the key bindings in `hyprland.lua` and two calls in MacLock, and takes MacShell's place.
  A drop-in of `macshell-update.service` changes MacLock again after each update.
- `./install.sh uninstall` undoes all of it and starts MacShell.
- `macshell-start-rs` starts macbar-rs again when it crashes; after 4 quick crashes the original MacShell takes over.
- `macshell-call` asks macbar-rs and, if it isn't there, the original.
- After changing the code: `cargo build --release --bin macbar-rs && ./install.sh`.
- The original has to stay installed: its font, logo and scripts are used.

Pairing a Bluetooth device goes through BlueZ's D-Bus interface (`bus::pair`), not `bluetoothctl --agent … pair` as in the original:
that asks before its agent is registered, and mice and keyboards are refused with AuthenticationFailed.

The dust of cleared notifications is drawn by the graphics chip (`shaders/dust.frag`, `Prog::Dust`); without one by the processor.

The glass of the Dock, the widgets and the bar shows the wallpaper chosen last, here or by another program (`awww img`, noticed within
4 s). A wallpaper chosen here is also written to `macdock/settings.json`, as the original does.
