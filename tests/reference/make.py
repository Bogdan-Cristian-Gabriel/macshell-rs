#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL sound popover, frozen, to a PNG.
make.py OUTDIR PNG BACKDROP.png DEVICES.json LIQUID(0|1) OPEN_T [HOVER PRESS]"""
import json, os, re, shutil, sys
out, png, bg, dev, liquid, ot = sys.argv[1:7]
hov, prs = (sys.argv[7:9] + ["0", "0"])[:2]
src = os.path.expanduser("~/.config/quickshell/MacShell/")
L = open(src + "MacBar.qml").read()
def block(start):
    i = L.index(start); j = L.index("{", i); d = 0; k = j; q = None
    while True:
        c = L[k]
        if q:
            if c == "\\": k += 1
            elif c == q or (c == "\n" and q != "`"): q = None
        elif L.startswith("//", k): k = L.index("\n", k)
        elif c in "\"'": q = c
        elif c == "{": d += 1
        elif c == "}":
            d -= 1
            if d == 0: return L[i:k + 1]
        k += 1
comps = "\n".join(block(f"component {n}:") for n in ("Glyph", "GlassCtx", "PopGlassCtx", "GGlass", "CCSlider", "AudioRow"))
i = L.index("id: volPop\n"); vol = "Item {\n" + block("id: volPop\n")[0:0]
s = L.rindex("Item {", 0, i); vol = block(L[s:i + 20])
vol = vol.replace("property real openT: opening ? 1 : 0", f"property real openT: {ot}")
i = L.index("id: pal\n"); s = L.rindex("QtObject {", 0, i); pal = block(L[s:i + 12])
slid = comps.replace("property real hoverT: hovering ? 1 : 0", f"property real hoverT: s.leftKind === 'speaker' && s.value > 0.59 && s.value < 0.61 ? {hov} : 0").replace("property real pressT: sma.pressed ? 1 : 0", f"property real pressT: s.leftKind === 'speaker' && s.value > 0.59 && s.value < 0.61 ? {prs} : 0")
d = json.load(open(dev)); S = json.load(open(os.path.expanduser("~/.config/macbar/settings.json")))
split, kind = block("function audioSplit"), block("function audioKind")
q = f'''import QtQuick
import QtQuick.Effects
import Quickshell
import Quickshell.Wayland
import "I18n.js" as I18n
import "Fonts.js" as Fonts
ShellRoot {{ id: root
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
 property bool liquidActive: {"true" if liquid == "1" else "false"}
 property url glassShaderUrl: "file://{os.path.expanduser('~/.config/macbar/liquidglass.frag.qsb')}"
 property bool effDark: true
 property real glassOpacity: {S["glassOpacity"]}
 property real glassLiquid: {S["glassLiquid"]}
 property real glassRim: {S["glassRim"]}
 property real glassGrain: {S["glassGrain"]}
 property real glassBlur: {S["glassBlur"]}
 property bool glassDebug: false
 property bool dockGlassFailed: false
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
 property var audioOutputs: {json.dumps([dict(v, id=v["name"]) for v in d["outputs"]])}
 property var audioInputs: {json.dumps([dict(v, id=v["name"]) for v in d["inputs"]])}
 property var sink: ({{ id: "{d["sink"]}" }})
 property var micSource: ({{ id: "{d["source"]}" }})
 property var appAudioKeys: []
 property bool muted: false
 property real volume: 0.6
 property real volLevel: 2
 property bool micMuted: false
 property real micVolume: 0.4
 function appByKey(k) {{ return null; }}
 function setVolume(v) {{}}
 function toggleMute() {{}}
 {split}
 {kind}
 {slid}
 {pal}
 PanelWindow {{ id: win
  WlrLayershell.layer: WlrLayer.Background
  WlrLayershell.namespace: "macshell-rs-reference"
  exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }}
  color: "transparent"
  mask: Region {{}}
  Item {{ id: ui; anchors.fill: parent
   property string pop: "vol"
   property real menuX: 1300
   property alias glassSrc: back
   Item {{ id: back; opacity: 0; width: 1600; height: 900; Image {{ anchors.fill: parent; source: "file://{bg}" }} }}
   {vol}
   Component.onCompleted: volPop.mx = 1300
  }}
 }}
 Timer {{ interval: 1300; running: true; onTriggered: ui.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}"), volPop.fullH, volCol.height); Qt.quit(); }}, Qt.size(1600, 900)) }}
}}'''
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in ("MenuBorder.qml", "CornerBorder.qml", "I18n.js", "Fonts.js"): shutil.copy(src + f, out)
for f in ("lang", "assets"): shutil.copytree(src + f, out + "/" + f)
open(out + "/shell.qml", "w").write(q)
