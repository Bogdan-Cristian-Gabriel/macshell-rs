#!/usr/bin/env python3
"""Build a Quickshell config that renders a page of the ORIGINAL Settings window to a PNG.
make_prefs.py OUTDIR PNG DATA.json PANE [WIDTH HEIGHT SCROLL]
DATA.json is what `macbar-rs --render-prefs OUT.png PANE` prints; compare the two pictures. Nothing in the page is clicked."""
import json, os, re, shutil, sys
out, png, data, pane = sys.argv[1:5]
W, H, SCROLL = (sys.argv[5:8] + ["800", "880", "0"][len(sys.argv[5:8]):])
src = os.path.expanduser("~/.config/quickshell/MacShell/")
code = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "make.py")).read()
L = open(src + "MacDock.qml").read()
exec(code[code.index("def block"):code.index("comps =")])      # the extractor of make.py
dock, B = L, open(src + "MacBar.qml").read()
J = json.load(open(data))
load = lambda n: json.load(open(os.path.expanduser(f"~/.config/{n}/settings.json")))
SB, SD = load("macbar"), load("macdock")
comps = "\n".join(block(f"component {n}:") for n in ("SCard", "SRow", "SLabel", "SSwitch", "SSlider", "SSegmented", "SButton", "SThemeTile", "SGlyph"))
i = L.index("id: prefsWindow\n"); s = L.rindex("Window {", 0, i); win = block(L[s:])
# the window becomes an item of a picture
for pat in (r"(?m)^\s*(minimumWidth|minimumHeight|color|flags|visible|title|width|height):.*\n",): 
    head, tail = win[:1500], win[1500:]
    win = re.sub(pat, "\n", head) + tail
win = re.sub(r"(?m)^\s*onVisibleChanged: if \(visible\).*\n", "\n", win, count=1)
win = re.sub(r"(?m)^\s*Component.onCompleted: applyScaledSize\(\)\n", "\n", win, count=1)
L = win
win = win.replace(block("function applyScaledSize"), "function applyScaledSize() {}", 1)
L = dock
ids = re.findall(r'\{ id: "(\w+)",\s*sec:', win)
win = win.replace("Window {", f'''Item {{
 property bool active: true
 property string title: "x"
 property int visibility: 0
 function showNormal() {{}}
 function showFullScreen() {{}}
 function startSystemMove() {{}}
 width: {W}; height: {H}
''', 1)
win = win.replace("property int cur: 0", f"property int cur: {ids.index(pane)}", 1).replace("property var backStack: []", "property var backStack: [0]", 1)
win = win.replace("id: flick\n", f"id: flick\n Timer {{ interval: 1500; running: true; onTriggered: flick.contentY = Math.max(0, Math.min(flick.contentHeight - flick.height, {SCROLL})) }}\n", 1)
def default(src_, k):
    m = re.search(rf"(?m)^\s*(?:readonly )?property (\w+) {k}: ([^/\n]*)", src_)
    return (m[1], m[2].strip().rstrip(";")) if m else None
used = set(re.findall(r"(?:root\.bar|\bbar)\.(\w+)", win + comps))
fun = {"applyLockClockPreset", "checkForUpdates", "connectBt", "connectWifi", "notifClearAnimated", "openUpdateLink", "refreshBt", "scanBt", "scanWifi", "setBarWidget", "setBrightness", "setVolume", "toggleBt", "toggleMute", "toggleWifi", "wifiJoin", "wpApply", "wpRefresh", "wpToggleFav", "lockScreen"}
given = {"brightness": J["bright"], "volume": J["volume"], "muted": J["muted"], "btBusy": "", "btError": "", "btScanning": False, "btOn": J["btOn"], "btDevices": J["btDevices"], "wifiOn": J["wifiOn"], "wifiSsid": J["wifiSsid"], "wifiNets": J["wifiNets"],
    "wpFiles": J["wpFiles"], "wpPreviews": {f["path"]: f["preview"] for f in J["wpFiles"] if f["preview"]}, "wpDirEff": J["wpDirEff"], "wpHasPair": J["pair"], "wallpaperPath": J["wallpaperPath"], "wallpaperVideo": J["wallpaperVideo"],
    "gaming": False, "gamingAutoActive": False, "updateChecking": False, "updateDialogOpen": False, "updateState": "", "updateVersion": "", "glassState": "ready", "glassVideo": "", "uiScale": 1}
props = []
for k in sorted(used - fun - {"menuBorderColor", "ccCatalog", "barWidgetEnabled", "setAppearance", "autoIsDark"}):
    if k in given: v = json.dumps(given[k])
    elif k in SB: v = json.dumps(SB[k])
    else:
        d = default(B, k)
        if not d: print("no default:", k); continue
        v = d[1]
    props.append(f"property var {k}: {'(' + v + ')' if v[:1] in '{[' else v}")
m = re.search(r"property var ccCatalog: \[", B); j = B.index("\n    ]", m.start()); cat = B[m.start():j + 6]
edge = "Qt.rgba(%f, %f, %f, 1)" % tuple(J["border"])
rootp = []
seen = set(re.findall(r"\broot\.(\w+)", win + comps))
special = {"bar", "hub", "fileUrl", "iconSrc", "fontForWeight", "items", "monList", "userName", "uiS", "settingsGlass", "glassShaderUrl", "glassState", "liquidActive", "glassClients", "wallpaperFor", "accentChoices", "tintChoices", "configDir", "monitorPrimary", "pendingOut", "revertLeft", "accent"}
for k in sorted(seen - special):
    if k in SD: rootp.append(f"property var {k}: {json.dumps(SD[k])}")
    elif re.search(rf"function {k}\(", L): rootp.append(f"function {k}() {{}}")
    elif (d := default(L, k)): rootp.append(f"property var {k}: {d[1]}")
    else: print("root: unknown", k)
arr = lambda k: (lambda i: L[i:L.index("\n    ]", i) + 6])(L.index(f"readonly property var {k}: ["))
nl = "\n "
q = f'''import QtQuick
import QtQuick.Effects
import QtQuick.Controls
import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import Quickshell.Wayland
import Quickshell.Services.Pipewire
import Quickshell.Services.UPower
import "I18n.js" as I18n
import "Fonts.js" as Fonts
ShellRoot {{ id: root
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
 {nl.join(rootp)}
 property color accent: {json.dumps(SD.get("accent", "#0a84ff"))}
 {arr("accentChoices")}
 {arr("tintChoices")}
 property var hub: null
 property string configDir: ""
 property string monitorPrimary: ""
 property string pendingOut: ""
 property int revertLeft: 0
 property string userName: {json.dumps(J["user"])}
 property real uiS: 1
 property bool settingsGlass: true
 property bool liquidActive: false
 property string glassState: "ready"
 property url glassShaderUrl: "file://{os.path.expanduser('~/.config/macbar/liquidglass.frag.qsb')}"
 property var glassClients: []
 property var monList: {json.dumps(J["monList"])}
 property var items: {json.dumps([dict(p, kind="app") for p in J["pins"]])}
 function wallpaperFor(n) {{ return ""; }}
 function fileUrl(p) {{ return p === "" ? "" : "file://" + encodeURI(p); }}
 function iconSrc(icon) {{ if (!icon) return Quickshell.iconPath("application-x-executable"); if (icon.charAt(0) === "/") return "file://" + icon; return Quickshell.iconPath(icon, "application-x-executable"); }}
 function fontForWeight(w, f) {{ return Number(w) >= 600 ? "Open Runde Semibold" : f; }}
 property var bar: QtObject {{
  {nl.join(props)}
  {cat}
  property color menuBorderColor: {edge}
  function barWidgetEnabled(n) {{ return barWidgets.indexOf(n) >= 0; }}
  property var barWidgets: {json.dumps(SB.get("barWidgets", ["appleMenu", "appMenus", "workspaces", "volume", "keyboard", "notifications", "wifi", "bluetooth", "privacy", "controlCenter", "clock"]))}
  {nl.join(f"function {f}() {{}}" for f in sorted(fun))}
 }}
 {comps}
 PanelWindow {{ id: outer
  WlrLayershell.layer: WlrLayer.Background
  WlrLayershell.namespace: "macshell-rs-reference"
  exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }}
  color: "transparent"
  mask: Region {{}}
  Item {{ id: all; width: {W}; height: {H}
  {win}
  }}
 }}
 Timer {{ interval: {4200 if pane == "wallpaper" else 2600}; running: true; onTriggered: all.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}")); Qt.quit(); }}, Qt.size({W}, {H})) }}
}}'''
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in os.listdir(src):
    if f in ("shell.qml", "MacBar.qml", "MacDock.qml", "Desktop.qml", "MacWidgets.qml"): continue
    (shutil.copytree if os.path.isdir(src + f) else shutil.copy)(src + f, out + "/" + f)
open(out + "/shell.qml", "w").write(q)
