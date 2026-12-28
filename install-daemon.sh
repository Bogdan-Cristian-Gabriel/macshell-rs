#!/bin/sh
# install-daemon.sh            build, install macshelld and patch the installed MacShell
# install-daemon.sh uninstall  undo all of it
set -eu
here=$(cd "$(dirname "$0")" && pwd)
conf="${XDG_CONFIG_HOME:-$HOME/.config}"
shell="$conf/quickshell/MacShell"
drop="$conf/systemd/user/macshell-update.service.d"
if [ "${1:-}" = uninstall ]; then
    python3 "$here/apply.py" "$shell" --revert
    rm -f "$HOME/.local/bin/macshelld" "$drop/macshell-rs.conf"
    rmdir "$drop" 2>/dev/null || true
    systemctl --user daemon-reload
    exit 0
fi
cargo build --release --manifest-path "$here/Cargo.toml"
python3 "$here/apply.py" "$shell" --check
install -Dm755 "$here/target/release/macshelld" "$HOME/.local/bin/macshelld"
# the daily MacShell update replaces the QML files: patch them again afterwards ("-": a patch that no longer fits is
# not an error, the unpatched shell works by itself)
mkdir -p "$drop"
printf '[Service]\nExecStartPost=-/usr/bin/python3 "%s/apply.py" "%s"\n' "$here" "$shell" > "$drop/macshell-rs.conf"
systemctl --user daemon-reload
python3 "$here/apply.py" "$shell"
