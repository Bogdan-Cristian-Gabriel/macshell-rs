#!/bin/bash
# install.sh            macbar-rs in place of MacShell: from now on, and at every login
# install.sh uninstall  MacShell again
# The original MacShell stays where it is: its font, logo and scripts are used, and it takes over if macbar-rs keeps crashing.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
conf="${XDG_CONFIG_HOME:-$HOME/.config}"; bin="$HOME/.local/bin"
hypr=$(readlink -f "$conf/hypr/hyprland.lua"); lock="$conf/quickshell/MacLock/LockScreen.qml"
drop="$conf/systemd/user/macshell-update.service.d"
[ "${1:-}" = lock ] || { [ "${WAYLAND_DISPLAY:-}" ] && [ "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]; } || { echo "Run this from a terminal inside Hyprland."; exit 1; }
mine() { tr '\0' '\n' 2>/dev/null </proc/$1/environ | grep -qx "WAYLAND_DISPLAY=$WAYLAND_DISPLAY"; }
shells() { for p in $(pgrep -u "$UID" -x 'qs|quickshell'); do if tr '\0' ' ' </proc/$p/cmdline | grep -qE -- '(-c|--config)[ =]?MacShell( |$)' && mine $p; then echo $p; fi; done; }
rusts() { for p in $(pgrep -u "$UID" -x macbar-rs); do if mine $p; then echo $p; fi; done; }
stop() { # stop shells|rusts
    local p; for p in $($1); do kill $p; done
    for _ in $(seq 50); do [ "$($1)" ] || return 0; sleep .1; done; echo "Did not stop: $($1)"; return 1; }
start() { hyprctl dispatch "hl.dsp.exec_cmd(\"sh $bin/$1\")" >/dev/null; for _ in $(seq 80); do sleep .1; if [ "$($2)" ]; then return 0; fi; done; echo "$1 did not start."; return 1; }
# swap TEXT TEXT FILE: every occurrence, only if there is one
swap() { python3 - "$@" <<'P'
import sys
a, b, f = sys.argv[1:]
s = open(f).read()
if a in s: open(f, "w").write(s.replace(a, b))
P
}
call_old='["qs", "-c", "MacShell", "ipc", "call", '
call_new='[Quickshell.env("HOME") + "/.local/bin/macshell-call", '

case "${1:-}" in
lock) # after an update of MacLock
    swap "$call_old" "$call_new" "$lock"; exit 0;;
uninstall)
    swap 'macshell-start-rs"' 'macshell-start"' "$hypr"
    swap 'local qs = "~/.local/bin/macshell-call "' 'local qs = "qs -c MacShell ipc call "' "$hypr"
    [ ! -f "$lock" ] || swap "$call_new" "$call_old" "$lock"
    rm -f "$drop/macbar-rs.conf"; rmdir "$drop" 2>/dev/null || true; systemctl --user daemon-reload
    hyprctl reload >/dev/null
    stop rusts; [ "$(shells)" ] || start macshell-start shells
    rm -f "$bin/macbar-rs" "$bin/macshell-start-rs" "$bin/macshell-call"
    echo "The original MacShell is running again."; exit 0;;
"") ;;
*) echo "Usage: $0 [uninstall]"; exit 2;;
esac

[ -x "$here/target/release/macbar-rs" ] || cargo build --release --bin macbar-rs --manifest-path "$here/Cargo.toml"
save="$HOME/Backups/macshell-install-$(date +%Y%m%d-%H%M%S)"; mkdir -p "$save"
for d in macbar macdock macwidgets macshell; do [ ! -e "$conf/$d" ] || cp -r "$conf/$d" "$save/"; done
cp "$hypr" "$save/"; [ ! -f "$lock" ] || cp "$lock" "$save/"
install -Dm755 "$here/target/release/macbar-rs" "$bin/macbar-rs"
install -m755 "$here/macshell-start-rs" "$here/macshell-call" "$bin/"
swap 'macshell-start"' 'macshell-start-rs"' "$hypr"
swap 'local qs = "qs -c MacShell ipc call "' 'local qs = "~/.local/bin/macshell-call "' "$hypr"
grep -q 'macshell-start-rs"' "$hypr" && grep -q 'macshell-call' "$hypr" || { echo "MacShell's lines were not found in $hypr."; cp "$save/hyprland.lua" "$hypr"; exit 1; }
if [ -f "$lock" ]; then
    swap "$call_old" "$call_new" "$lock"
    # the daily update brings the original file back
    mkdir -p "$drop"; printf '[Service]\nExecStartPost=-/bin/bash "%s/install.sh" lock\n' "$here" > "$drop/macbar-rs.conf"; systemctl --user daemon-reload
fi
# Hyprland doesn't always notice the change by itself: the keys would go on calling MacShell
hyprctl reload >/dev/null
stop shells; stop rusts
start macshell-start-rs rusts || { "$0" uninstall; exit 1; }
sleep 3; [ "$(rusts)" ] || { echo "macbar-rs has stopped; bringing MacShell back."; "$0" uninstall; exit 1; }
echo "macbar-rs is running (PID $(rusts)). Backup: $save. To go back: $here/install.sh uninstall"
