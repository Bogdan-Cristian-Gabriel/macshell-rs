#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL desktop widgets with made up data to one PNG of a 1600x900 screen at 1.2.
make_widget.py OUTDIR PNG WALLPAPER.png COVER.png dark|light SCALE LIST.json
LIST.json: [[type, style, size, x, y, [flags as for macbar-rs --render-widget]], …]; compare with that option's pictures."""
import json, os, re, shutil, sys
out, png, wall, cover, look, scale, lst = sys.argv[1:8]
src = os.path.expanduser("~/.config/quickshell/MacShell/")
S = json.load(open(os.path.expanduser("~/.config/macdock/settings.json")))
L, k, dark = json.load(open(lst)), float(scale), look == "dark"
dims = lambda s: [int(v * k + .5) for v in {"small": (185, 185), "medium": (395, 185), "large": (375, 385)}[s]]
edge = 'Qt.rgba(0.557, 0.557, 0.576, 1)'
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in os.listdir(src):
    if f.endswith((".js", ".qml")) and f != "shell.qml": shutil.copy(src + f, out)
for f in ("lang", "assets"): shutil.copytree(src + f, out + "/" + f)
# a day and a time that stay
for f in ("CalendarWidget.qml", "ClockWidget.qml"):
    p = out + "/" + f; t = open(p).read(); t = t.replace("new Date()", "new Date(2026, 11, 27, 9, 41, 23, 400)"); open(p, "w").write(t)
bar = open(src + "MacBar.qml").read()
fn = re.search(r"readonly property color menuBorderColor:.*", bar)
def one(w):
    t, st, sz, x, y, fl = w
    a, b = dims(sz)
    pl = "null" if "none" in fl else f'''({{ trackTitle: "A Song Title", trackArtist: "{'An Artist With a Long Name and Others' if 'long' in fl else 'Artist'}", trackAlbum: "Album", trackArtUrl: "{'file://' + cover if 'cover' in fl else ''}", isPlaying: {json.dumps('playing' in fl)},
      shuffleSupported: true, shuffle: true, loopSupported: true, loopState: MprisLoopState.Track, positionSupported: true, position: 83.2, lengthSupported: true, length: 215, canSeek: true }})'''
    s = f"file://{cover}" if "src" in fl else ""
    return f'''  WidgetVisual {{ x: {x}; y: {y}; width: {a}; height: {b}; sx: {x}; sy: {y}; sw: 1600; sh: 900; sname: "X"; wtype: "{t}"; wstyle: "{st}"; wsize: "{sz}"; wsrc: "{cover if 'src' in fl else ''}"
   host: QtObject {{ property var player: {pl}; property int wxCode: {2 if "cloud" in fl else 0}
    property real widgetScale: {k}; property string fontFamily: "Open Runde"; property string boldFontFamily: "Open Runde Semibold"; property real playerScale: 0.8
    property string wxCity: "Bucharest"; property bool wxLocated: true; property bool wxReady: true; property int wxTemp: 21; property int wxHi: 24; property int wxLo: 12; property bool wxDay: true; property string wxError: ""
    property var wxInfo: ({{ t: wxCode ? "Partly Cloudy" : "Sunny", k: wxCode ? "partly" : "sun" }})
    property var wxHourly: [["Now",21,"sun"],["3PM",22,"partly"],["4PM",20,"cloud"],["5PM",18,"rain"],["6PM",9,"moon"],["7PM",-4,"snow"]].map(a => ({{ h: a[0], t: a[1], k: a[2] }}))
    property var wxDaily: [["Today",12,24,"sun"],["Mon",10,22,"rain"],["Tue",8,15,"sun"],["Wed",-2,9,"snow"],["Thu",3,17,"storm"]].map(a => ({{ d: a[0], lo: a[1], hi: a[2], k: a[3] }}))
    property var lyricsLines: {{ var o = [], l = ["First line of the song", "The second one is a good deal longer than the first", "Short", ""]; for (var i = 0; i < 12; i++) o.push({{ t: 60 + i * 6, text: l[i % 4] }}); return o; }}
    property string lyricsState: "ok"; property bool lyricsSynced: true; property bool lyricsWanted: false
    property string glassState: "ready"; property string glassShaderOut: "{os.path.expanduser('~/.config/macwidgets/liquidglass.frag.qsb')}"
    function fileUrl(p) {{ return p === "" ? "" : "file://" + p; }} function wallpaperFor(n) {{ return "{wall}"; }}
    property string liveWallVideo: ""; property bool liveWallPaused: false; property bool editing: false; property bool darkGlass: {json.dumps(dark)}
    property real glassOpacity: {S["glassOpacity"]}; property real glassBlur: {S["glassBlur"] + 11}; property real glassLiquid: {S["glassLiquid"]}; property real glassRim: {S["glassRim"]}; property real glassGrain: 0; property color borderTint: root.edge }}
   {"Timer { interval: 700; running: true; onTriggered: parent.children[0].item.lyricsOn = true }" if "lyrics" in fl else ""} }}'''
i = bar.index("readonly property color menuBorderColor"); mb = bar[i:bar.index("\n    }", i) + 6] if "{" in bar[i:bar.index("\n", i)] else bar[i:bar.index("\n", i)]
q = f'''import QtQuick
import Quickshell
import Quickshell.Wayland
import Quickshell.Services.Mpris
ShellRoot {{ id: root
 property bool darkMode: {json.dumps(dark)}
 property color accent: "#8e8e93"
 property color edge: EDGE
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
 PanelWindow {{ WlrLayershell.layer: WlrLayer.Background; WlrLayershell.namespace: "macshell-rs-reference"; exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }} color: "transparent"; mask: Region {{}}
  Item {{ id: all; anchors.fill: parent
  Image {{ anchors.fill: parent; source: "file://{wall}" }}
{chr(10).join(one(w) for w in L)}
  }} }}
 Timer {{ interval: 2600; running: true; onTriggered: all.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}")); Qt.quit(); }}, Qt.size(1600, 900)) }}
}}'''
# MacShell's own formula, as panel::edge_colour has it
import colorsys
e = os.environ.get("EDGE")
q = q.replace("EDGE", e if e else edge, 1)
open(out + "/shell.qml", "w").write(q)
