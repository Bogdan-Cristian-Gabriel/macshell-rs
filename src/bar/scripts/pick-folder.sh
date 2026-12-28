d="$1"; [ -d "$d" ] || d="$HOME"
if command -v zenity >/dev/null 2>&1; then zenity --file-selection --directory --filename="$d/" --title="Wallpaper folder" 2>/dev/null
elif command -v kdialog >/dev/null 2>&1; then kdialog --getexistingdirectory "$d" 2>/dev/null
elif command -v yad >/dev/null 2>&1; then yad --file --directory --filename="$d/" 2>/dev/null
else echo "!nopicker"; fi
exit 0
