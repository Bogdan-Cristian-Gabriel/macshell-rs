#!/bin/bash
# trial.sh [MINUTES]: macbar-rs in place of MacShell for a while (10 minutes), then MacShell again.
# MacShell also comes back when macbar-rs ends by itself, on Ctrl+C and when the terminal is closed.
# Nothing is installed. The settings are copied to ~/Backups first; what is changed during the trial stays changed.
min=${1:-10}
case $min in ''|*[!0-9]*|0) echo "Usage: $0 [minutes]"; exit 2;; esac
here=$(cd "$(dirname "$0")" && pwd); bin=$here/target/release/macbar-rs
conf=${XDG_CONFIG_HOME:-$HOME/.config}
[ -x "$bin" ] || { echo "$bin is missing: cargo build --release --bin macbar-rs"; exit 1; }
[ "$WAYLAND_DISPLAY" ] && [ "$HYPRLAND_INSTANCE_SIGNATURE" ] || { echo "Run this from a terminal inside Hyprland."; exit 1; }
var() { tr '\0' '\n' 2>/dev/null </proc/$1/environ | grep "^$2="; }
# MacShell of this session only (not MacLock, not one of another compositor)
shells() { for p in $(pgrep -u "$UID" -x 'qs|quickshell'); do tr '\0' ' ' </proc/$p/cmdline | grep -qE -- '(-c|--config)[ =]?MacShell( |$)' && [ "$(var $p WAYLAND_DISPLAY)" = "WAYLAND_DISPLAY=$WAYLAND_DISPLAY" ] && echo $p; done; }
old=$(shells); [ "$old" ] || { echo "MacShell is not running in this session; nothing was changed."; exit 1; }
for p in $(pgrep -u "$UID" -x macbar-rs); do [ "$(var $p WAYLAND_DISPLAY)" = "WAYLAND_DISPLAY=$WAYLAND_DISPLAY" ] && { echo "macbar-rs is already running (PID $p): stop it first."; exit 1; }; done
# the look it was started with
while IFS= read -r l; do export "$l"; done < <(tr '\0' '\n' </proc/${old%%$'\n'*}/environ | grep -E '^(QS_ICON_THEME|QT_[A-Z_]+)=')
day=$(date +%Y%m%d-%H%M%S); save=$HOME/Backups/macshell-trial-$day; log=$save/macbar-rs.log
mkdir -p "$save" || exit 1
for d in macbar macdock macwidgets macshell; do [ ! -e "$conf/$d" ] || cp -r "$conf/$d" "$save/" || { echo "Copying the settings failed; nothing was changed."; exit 1; }; done
new= ended=
back() {
    [ "$ended" ] && return; ended=1; trap '' INT TERM HUP
    [ "$new" ] && kill "$new" 2>/dev/null
    for _ in $(seq 30); do kill -0 "$new" 2>/dev/null || break; sleep .1; done
    kill -9 "$new" 2>/dev/null
    # a program inherits ignored signals: without this it could not be stopped normally
    [ "$(shells)" ] || (trap - INT TERM HUP; exec setsid qs -c MacShell >/dev/null 2>&1 </dev/null) &
    for _ in $(seq 50); do sleep .1; [ "$(shells)" ] && break; done
    if [ "$(shells)" ]; then echo "MacShell is running again."; else echo "MacShell did not start. Run:  qs -c MacShell -d"; fi
    echo "Previous settings and the log: $save"
    for d in macbar macdock macwidgets macshell; do diff -rq "$save/$d" "$conf/$d" 2>/dev/null; done
}
trap back EXIT; trap 'exit 130' INT; trap 'exit 143' TERM HUP
echo "Stopping MacShell. It comes back by itself in $min min; for sooner press Ctrl+C here."
kill $old; for _ in $(seq 50); do [ "$(shells)" ] || break; sleep .1; done
[ "$(shells)" ] && { echo "MacShell did not stop."; exit 1; }
"$bin" >"$log" 2>&1 & new=$!
# the same keys, for macbar-rs; they do nothing once it is gone and disappear when Hyprland's config is read again
while IFS='|' read -r k c; do hyprctl eval "hl.bind(\"$k\", hl.dsp.exec_cmd(\"$bin call $c\"))" >/dev/null 2>&1 </dev/null; done <<'K'
SUPER + V|spotlight clipboard
SUPER + period|spotlight emoji
SUPER + Space|spotlight toggle
ALT + TAB|switcher next
CTRL + ALT + W|wallpapers toggle
PRINT|screenshot region
K
end=$((SECONDS + min * 60))
while [ $SECONDS -lt $end ]; do
    kill -0 "$new" 2>/dev/null || { wait "$new"; echo "macbar-rs stopped by itself (code $?). Last lines:"; tail -5 "$log"; exit 1; }
    sleep 1
done
echo "Time is up. Memory at the end: $(awk '/^Pss:/{printf "%.0f MB", $2/1024}' /proc/$new/smaps_rollup)"
