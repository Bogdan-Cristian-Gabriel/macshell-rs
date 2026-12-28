#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL Control Center (frozen) and three notification cards to a PNG.
make_cc.py OUTDIR PNG BACKDROP.png OPEN_T      compare with: macbar-rs --render-cc OUT.png BACKDROP.ppm OPEN_T"""
import json, os, re, shutil, sys
out, png, bg, ot = sys.argv[1:5]
src = os.path.expanduser("~/.config/quickshell/MacShell/")
code = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "make.py")).read()
L = open(src + "MacBar.qml").read()
exec(code[code.index("def block"):code.index("comps =")])      # the extractor of make.py
comps = "\n".join(block(f"component {n}:") for n in ("Glyph", "GlassCtx", "GGlass", "CCTile", "CCPill", "CCBtn", "CCSlider", "NotifBody"))
def item(mark, kind="Item {"):
    i = L.index(mark); s = L.rindex(kind, 0, i); return block(L[s:i + len(mark)])
cc = item("id: cc\n").replace("property real openT: opening ? 1 : 0", f"property real openT: {ot}")
pal, ccpal = item("id: pal\n", "QtObject {"), item("id: ccPal\n", "QtObject {")
cat = block("function ccLayout"); defs = block("function ccDef")
i = L.index("readonly property var ccCatalog"); catalog = L[i:L.index("]\n", i) + 1]
S = json.load(open(os.path.expanduser("~/.config/macbar/settings.json")))
q = f'''import QtQuick
import QtQuick.Effects
import Quickshell
import Quickshell.Wayland
import "I18n.js" as I18n
import "Fonts.js" as Fonts
ShellRoot {{ id: root
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
 property bool ccLiquid: true
 property bool liquidActive: false
 property bool ccPanelGlass: false
 property string ccStyle: "dock"
 property url glassShaderUrl: "file://{os.path.expanduser('~/.config/macbar/liquidglass.frag.qsb')}"
 property url dockGlassUrl: "file://{os.path.expanduser('~/.config/macdock/dockglass.frag.qsb')}"
 property bool dockGlassFailed: false
 property bool effDark: true
 property bool ccDark: true
 property bool panelDarkMode: true
 property bool darkMode: true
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
 function ccMix(l, d) {{ return d; }}
 function fontForWeight(w, f) {{ return Number(w) >= 600 ? "Open Runde Semibold" : f; }}
 property int barH: 23
 property real barHeight: 23
 property real barPopupScale: 1600 / 1920
 property bool wifiOn: true
 property int wifiLevel: 3
 property string wifiSsid: "Home"
 property bool btOn: false
 property int btConnected: 0
 property string btConnectedName: ""
 property bool airplane: false
 property bool dnd: false
 property bool nightOn: true
 property bool keepAwake: false
 property bool gaming: false
 property bool gamingMode: false
 property bool gamingAuto: true
 property bool gamingAutoActive: false
 property bool recording: false
 property var player: null
 property real brightness: 0.7
 property bool muted: false
 property real volume: 0.6
 property bool privacyAny: false
 property var privacyRows: []
 property var privacy: ({{ mic: [], cam: [], share: [] }})
 function barWidgetEnabled(x) {{ return true; }}
 function refreshWifi() {{}}
 function refreshBt() {{}}
 function refreshBrightness() {{}}
 function recTime() {{ return ""; }}
 {catalog}
 property var ccControls: {json.dumps(S["ccControls"])}
 property var ccDefault: ccControls
 readonly property real ccCellH: 66
 readonly property real ccGap: 6
 readonly property real ccSliderGap: 10
 readonly property var ccPlan: ccLayout(ccControls)
 {defs}
 {cat}
 {comps}
 {pal}
 {ccpal}
 Component {{ id: wifiContent; Item {{ property var pp; property bool showBack; signal back() }} }}
 Component {{ id: btContent; Item {{ property var pp; property bool showBack; signal back() }} }}
 PanelWindow {{ id: win
  WlrLayershell.layer: WlrLayer.Background
  WlrLayershell.namespace: "macshell-rs-reference"
  exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }}
  color: "transparent"
  mask: Region {{}}
  Item {{ id: ui; anchors.fill: parent
   property string pop: "cc"
   property string ccPage: ""
   property bool ccEdit: false
   property alias glassSrc: back
   Item {{ id: back; opacity: 0; width: 1600; height: 900; Image {{ anchors.fill: parent; source: "file://{bg}" }} }}
   {cc}
   Repeater {{
    model: [["Mail", "New message", "Short text", 1],
     ["Calendar", "A rather long title that needs to be broken into two lines, maybe three", "The body is longer than three lines as well, so that both the wrapping at spaces and the ellipsis at the end of the last line can be compared with what Qt makes of the same text.", 1],
     ["Power", "Battery low", "", 2]]
    delegate: Rectangle {{ required property var modelData; required property int index
     x: 20; y: 40 + 140 * index; width: 356; height: nbd.height; color: "transparent"; border.width: 1; border.color: "white"
     NotifBody {{ id: nbd; t: pal; width: 356; showTime: true; app: modelData[0]; summary: modelData[1]; body: modelData[2]; urgency: modelData[3] }} }}
   }}
  }}
 }}
 Timer {{ interval: 1600; running: true; onTriggered: ui.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}"), cc.height); Qt.quit(); }}, Qt.size(1600, 900)) }}
}}'''
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in ("MenuBorder.qml", "CornerBorder.qml", "MorphText.qml", "I18n.js", "Fonts.js"): shutil.copy(src + f, out)
for f in ("lang", "assets"): shutil.copytree(src + f, out + "/" + f)
open(out + "/shell.qml", "w").write(q)
