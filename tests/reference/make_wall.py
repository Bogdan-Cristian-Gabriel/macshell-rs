#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL wallpaper picker or screenshot view, open and at rest, to a PNG.
make_wall.py OUTDIR PNG wall FOLDER [SELECTED]  |  make_wall.py OUTDIR PNG shot SCREEN.ppm [sel]
compare with: macbar-rs --render-spot OUT.png wallpapers FOLDER [SELECTED]  |  screenshot SCREEN.ppm [sel]"""
import json, os, re, shutil, sys
out, png, mode = sys.argv[1:4]
text = sys.argv[4] if len(sys.argv) > 4 else ""
src = os.path.expanduser("~/.config/quickshell/MacShell/")
code = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "make.py")).read()
L = open(src + "MacBar.qml").read()
exec(code[code.index("def block"):code.index("comps =")])      # the extractor of make.py
comps = "\n".join(block(f"component {n}:") for n in ("Glyph", "GlassCtx", "GGlass", "LGlass", "CCBtn", "ContourGlow"))
def item(mark, kind="Item {"):
    i = L.index(mark); s = L.rindex(kind, 0, i); return block(L[s:i + len(mark)])
def upto(a, b):
    i = L.index(a); return L[i:L.index(b, i)]
S = json.load(open(os.path.expanduser("~/.config/macbar/settings.json")))
pal = item("id: pal\n", "QtObject {")
panel = item("id: wpPanel\n")
shot = item("id: sroot\n").replace("Component.onCompleted: forceActiveFocus()", "").replace("NumberAnimation on opacity { from: 0; to: 1; duration: 120 }", "")
files = []
if mode == "wall":
    names = sorted(n for n in os.listdir(text))
    thumbs = {}
    import hashlib
    for n in names:
        p = os.path.join(text, n)
        if n.endswith(".mp4"): thumbs[n] = os.path.expanduser("~/.cache/macshell/thumbs/") + hashlib.md5(f"{p}:{int(os.stat(p).st_mtime)}".encode()).hexdigest()[:16]
    files = [dict(path=os.path.join(text, n), name=n.rsplit(".", 1)[0], fav=False, video=n in thumbs, thumb=thumbs[n] + ".jpg" if n in thumbs else "", preview="") for n in names]
    files[1]["fav"] = True
    cur = files[2]["path"]; files = [files[1], files[0]] + files[2:]
sel = sys.argv[5] if len(sys.argv) > 5 else ""
q = f'''import QtQuick
import QtQuick.Effects
import Quickshell
import Quickshell.Io
import Quickshell.Hyprland
import Quickshell.Wayland
import "I18n.js" as I18n
import "Fonts.js" as Fonts
ShellRoot {{ id: root
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
 property bool liquidActive: false
 property url glassShaderUrl: ""
 property bool effDark: true
 property bool panelDarkMode: true
 property bool panelTextWhite: true
 property bool darkMode: true
 property bool reduceMotion: false
 property real glassOpacity: {S["glassOpacity"]}
 property real glassLiquid: {S["glassLiquid"]}
 property real glassRim: {S["glassRim"]}
 property real glassGrain: {S["glassGrain"]}
 property real glassBlur: {S["glassBlur"]}
 property bool glassDebug: false
 property string glassState: "ready"
 property string fontFamily: "Open Runde"
 property color accent: "{S["accent"]}"
 property real ptk: 1
 property real dk: 1
 readonly property color menuBorderColor: {{ var c = Qt.color("#8A9AB5"), h = c.hslHue, sat = c.hslSaturation, l = c.hslLightness; return Qt.hsla(h, Math.max(0.28, Math.min(0.75, sat)), Math.max(0.66, Math.min(0.86, l * 0.5 + 0.50)), 1); }}
 function mixp(l, d) {{ return d; }}
 function mixc(l, d) {{ return d; }}
 function fontForWeight(w, f) {{ return Number(w) >= 600 ? "Open Runde Semibold" : f; }}
 property var wpShown: {json.dumps(files)}
 property var wallpaperFavs: ["x"]
 property string wallpaperVideo: ""
 property string wallpaperPath: "{cur if files else ""}"
 property string wpDirEff: "{text}"
 property string wpQuery: ""
 property string wpStatus: ""
 property bool wpOpen: true
 property real wpBlur: 40
 function wpApply(p) {{}}
 function wpToggleFav(p) {{}}
 function wpSetDir(d) {{}}
 function wpPickFolder() {{}}
 function fileUrl(p) {{ return p === "" ? "" : "file://" + p; }}
 function shotClose() {{}}
 {pal}
 PanelWindow {{ id: win
  WlrLayershell.layer: WlrLayer.Background
  WlrLayershell.namespace: "macshell-rs-reference"
  exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }}
  color: "transparent"
  mask: Region {{}}
  {comps}
  Item {{ id: ui; anchors.fill: parent
   property bool toastScreen: true
   Item {{ id: wpBackdrop; property var item: null }}
   Item {{ id: wpRoot; anchors.fill: parent; visible: {"true" if mode == "wall" else "false"}; {panel} }}
   Item {{ id: shw; anchors.fill: parent; visible: {"true" if mode == "shot" else "false"}
    property url snap: "{"file://" + text if mode == "shot" else ""}"
    property real k: 1.2
    property real ax: 0; property real ay: 0; property real px: {900 if sel else 0}; property real py: {520 if sel else 0}
    property real selX: 300; property real selY: 200; property real selW: {600 if sel else 0}; property real selH: {320 if sel else 0}
    property bool dragging: false; property bool grabbing: false
    readonly property bool hasSel: selW > 1 && selH > 1
    {shot}
   }}
  }}
 }}
 Timer {{ interval: 500; running: {"true" if mode == "wall" and sel else "false"}; onTriggered: wpGridRef().currentIndex = {sel if mode == "wall" and sel else 0} }}
 function wpGridRef() {{ var q = [ui]; while (q.length) {{ var i = q.shift(); if (i.cellWidth !== undefined && i.currentIndex !== undefined) return i; for (var c of i.children) q.push(c); }} return null; }}
 Timer {{ interval: 2600; running: true; onTriggered: ui.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}")); Qt.quit(); }}, Qt.size(1600, 900)) }}
}}'''
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in ("MenuBorder.qml", "CornerBorder.qml", "MorphText.qml", "I18n.js", "Fonts.js"): shutil.copy(src + f, out)
for f in ("lang", "assets"): shutil.copytree(src + f, out + "/" + f)
open(out + "/shell.qml", "w").write(q)
