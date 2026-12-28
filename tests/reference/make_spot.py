#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL Spotlight, window switcher or volume display, open and at rest, to a PNG.
make_spot.py OUTDIR PNG home|actions|apps|clip|emoji|switcher|osd [TEXT]
compare with: macbar-rs --render-spot OUT.png home|actions|apps|clipboard|emoji|switcher|osd [TEXT]"""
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
spot = item("id: spot\n").replace('opacity: vis\n', 'opacity: 1\n', 1)
state = upto('property string spMode: "home"', "function spEscape()")
state += "\n".join(block(f"function {f}(") for f in ("spEscape", "spMove", "spActivate", "spEnter", "spKey", "spToggleSection"))
STUBS = set("clipFiltered clipRefresh clipClear clipDelete clipPick emojiPick launchApp loadRecents updateFileSearch swIcon swCommit mixp mixc fontForWeight".split())
data = upto("readonly property var appList: {", "function searchApps") + block("function searchApps") + block("function appSearchSection") + block("function iconSrc") + upto("readonly property var emojiIndex", "function emojiEnsure") + block("function emojiItems(")
todo, done = ["actionItems", "homeItems"], set()
while todo:                                                    # the pure functions behind the results
    f = todo.pop()
    if f in done or f in STUBS or f"function {f}(" in data or f"function {f}(" not in L: continue
    done.add(f); b = block(f"function {f}("); data += "\n" + b
    todo += re.findall(r"\b(\w+)\(", b)
sw, osd = item("id: swPanel\n"), item("id: levelOsd\n")
pal, ppal = item("id: pal\n", "QtObject {"), item("id: panelPal\n", "QtObject {")
long = "a longer line that does not fit into the row because it simply goes on and on and on, with no end in sight"
clips = [("text", "Some copied text", None, "Text"), ("url", "https://archlinux.org/packages/", None, "URL • archlinux.org"), ("color", "#8e8e93", None, "Color"), ("text", long, None, "Text"),
         ("image", "[[ binary data 12 KiB png 640x480 ]]", "Image 640×480", "Image • PNG • 12 KiB")]
clips = [dict(id=str(n + 1), kind=k, text=t, title=ti or t, label=l, sub=l, thumb="", color=t if k == "color" else "") for n, (k, t, ti, l) in enumerate(clips)]
q = f'''import QtQuick
import QtQuick.Effects
import Quickshell
import Quickshell.Io
import Quickshell.Hyprland
import Quickshell.Wayland
import "EmojiData.js" as EmojiData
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
 property int barH: 23
 property real barPopupScale: 1600 / 1920
 property string emojiFont: "Noto Color Emoji"
 property var emojiList: EmojiData.list
 property var emojiRecent: ["😀", "❤️", "🇷🇴", "👩‍💻"]
 property var appUsage: ({{}})
 property bool clipHistory: true
 property bool clipAutoPaste: true
 property bool clipLoading: false
 property string clipState: "ok"
 property var clipEntries: {json.dumps(clips)}
 property var recentFiles: []
 property var fileResults: []
 property string launcher: ""
 function clipFiltered(q) {{ return clipEntries; }}
 function clipRefresh() {{}}
 function clipClear() {{}}
 function clipDelete(e) {{}}
 function clipPick(e, p) {{}}
 function emojiPick(e) {{}}
 function launchApp(e) {{}}
 function loadRecents() {{}}
 function updateFileSearch(q) {{}}
 property bool osdVisible: true
 property string osdKind: "volume"
 property real osdValue: {text if mode == "osd" and text else 0.6}
 property bool swOpen: true
 property int swIndex: 1
 property real switcherBlur: 15
 property string switcherStyle: "glass"
 property var swApps: [{{ name: "kitty", icon: "kitty" }}, {{ name: "System Settings", icon: "preferences-system" }}, {{ name: "Clock", icon: Qt.resolvedUrl("assets/macshell-logo.png").toString().replace("file://", "") }}, {{ name: "Firefox", icon: "firefox" }}]
 function swIcon(a) {{ return iconSrc(a.icon); }}
 function swCommit() {{}}
 {data}
 {pal}
 {ppal}
 PanelWindow {{ id: win
  WlrLayershell.layer: WlrLayer.Background
  WlrLayershell.namespace: "macshell-rs-reference"
  exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }}
  color: "transparent"
  mask: Region {{}}
  {comps}
  Item {{ id: ui; anchors.fill: parent
   property string pop: "spot"
   property string armed: ""
   property bool toastScreen: true
   property var glassSrc: null
   {state}
   Item {{ id: swBackdrop; property var item: null }}
   Item {{ id: swRoot; anchors.fill: parent; visible: {"true" if mode == "switcher" else "false"}; {sw} }}
   Item {{ anchors.fill: parent; visible: {"true" if mode == "osd" else "false"}; {osd} }}
   Item {{ id: spotRoot; anchors.fill: parent; visible: {"false" if mode in ("switcher", "osd") else "true"}
    Item {{ id: spotWin; property bool openish: true }}
    Item {{ id: clipGhost; property var en: null; property real px: 0; property real py: 0; function start(e) {{}} function drop(o) {{}} }}
    GlassCtx {{ id: spg; frame: spotRoot; liquid: false; dark: true; tint: root.glassOpacity; strength: root.glassLiquid; rim: root.glassRim; rimTint: 1; ringW: 0.9; whiteEdge: false; grain: root.glassGrain; blur: 15; blurMul: 10 }}
    {spot}
   }}
  }}
 }}
 Timer {{ interval: 300; running: true; onTriggered: {{
   if ("{mode}" !== "osd" && "{mode}" !== "switcher" && "{mode}" !== "home") ui.spSetMode("{mode}");
   var t = {json.dumps(text)};
   if (t !== "") {{ if ("{mode}" === "emoji") emojiInput.text = t; else if ("{mode}" === "apps") appsInput.text = t; else spInput.text = t; ui.spQuery = t; }} }} }}
 Timer {{ interval: 2600; running: true; onTriggered: ui.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}")); Qt.quit(); }}, Qt.size(1600, 900)) }}
}}'''
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in ("MenuBorder.qml", "CornerBorder.qml", "MorphText.qml", "LiquidScrollBar.qml", "contourglow.frag.qsb", "EmojiData.js", "I18n.js", "Fonts.js"): shutil.copy(src + f, out)
for f in ("lang", "assets"): shutil.copytree(src + f, out + "/" + f)
open(out + "/shell.qml", "w").write(q)
