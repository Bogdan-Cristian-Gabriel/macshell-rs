state="$HOME/.config/macshell/wallpaper-video"
rm -f "$state" "$HOME/.config/macshell/wallpaper-video-play" "$HOME/.config/macshell/wallpaper-video-glass"
supfile="$HOME/.cache/macshell/wallsup.pid"
if [ -f "$supfile" ]; then g=$(cat "$supfile" 2>/dev/null); case "$g" in ""|*[!0-9]*) ;; *) kill -TERM -- "-$g" 2>/dev/null ;; esac; rm -f "$supfile"; fi
pkill -CONT -x mpvpaper >/dev/null 2>&1
pkill -TERM -x mpvpaper >/dev/null 2>&1
for i in 1 2 3 4 5; do pgrep -x mpvpaper >/dev/null || break; sleep 0.1; done
pkill -KILL -x mpvpaper >/dev/null 2>&1
