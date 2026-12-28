#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL Dock, at rest or with the pointer on an item, to a PNG.
make_dock.py OUTDIR PNG ITEMS.json rest|hover|label|menu|trash flat|liquid
ITEMS.json is what `macbar-rs --render-dock OUT.png MODE STYLE [KEY]` prints; compare the two pictures."""
import json, os, re, shutil, sys
out, png, items, mode, style = sys.argv[1:6]
src = os.path.expanduser("~/.config/quickshell/MacShell/")
code = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "make.py")).read()
L = open(src + "MacDock.qml").read()
exec(code[code.index("def block"):code.index("comps =")])      # the extractor of make.py
def item(mark, kind="Item {"):
    i = L.index(mark); s = L.rindex(kind, 0, i); return block(L[s:i + len(mark)])
def upto(a, b):
    i = L.index(a); return L[i:L.index(b, i)]
J = json.load(open(items))
S = json.load(open(os.path.expanduser("~/.config/macdock/settings.json")))
for i in J["items"]:
    if i["title"]: i["tl"] = {"title": i["title"]}
ui = item("id: ui\n")
def put(a, b):
    global ui
    assert ui.count(a) == 1, a
    ui = ui.replace(a, b)
hot = mode in ("hover", "label")
put("property real mx: 0", f"property real mx: {J['mx']}")
put("readonly property bool active: dragging || (hh.hovered && hh.point.position.y > activeTop && !tucked)", f"readonly property bool active: {'true' if hot else 'false'}")
put("readonly property bool tipOn: root.showLabels && !cell.isSep && ma.containsMouse && !ma.pressed && !ui.menuOpen && !ui.dragging", f"readonly property bool tipOn: {json.dumps(mode == 'label')} && cell.key === {json.dumps(J['key'])}")
put("onMenuModelChanged: measureMenu()", "onMenuModelChanged: measureMenu()\n                function openAt(k) { for (var i = 0; i < root.items.length; i++) if (root.items[i].key === k) { var c = rep.itemAt(i); menuCx = c.mapToItem(ui, c.width / 2, 0).x; menuModel = root.menuItems; menuItem = root.items[i]; } }")
props = upto("    property string dockStyle:", "    property bool showTrash")
logic = upto("    readonly property real effMag", "    readonly property string configDir")
keys = ["iconSize", "magnification", "magnificationEnabled", "spacing", "margin", "cornerRadius", "glassOpacity", "dockStyle", "glassRim", "glassGrain", "glassLiquid", "glassBlur", "accent", "wallpaperPath", "hideDelay", "showLabels", "showIndicators", "bounceOnLaunch", "iconTint", "iconTintColor", "iconTintStrength"]
if os.environ.get("TINT"): S.update(iconTint=True, iconTintColor="#0a84ff", iconTintStrength=1.0)
if style == "flat": S["dockStyle"] = "blur"
seps = sum(i["kind"] == "sep" for i in J["items"])
edge = "Qt.rgba(%f, %f, %f, 1)" % tuple(J["edge"])
q = f'''import QtQuick
import QtQuick.Effects
import QtQuick.Shapes
import Quickshell
import Quickshell.Io
import Quickshell.Hyprland
import Quickshell.Wayland
import "I18n.js" as I18n
ShellRoot {{ id: root
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
{props}
 property int iconSize: 52
 property real magnification: 1.7
 property bool magnificationEnabled: true
 property int spacing: 6
 property int hPad: 10
 property int topPad: 8
 property int bottomPad: 9
 property int cornerRadius: 18
 property int margin: 6
 property bool darkMode: true
 readonly property bool dockDark: true
 property bool showLabels: true
 property bool showIndicators: true
 property bool bounceOnLaunch: true
 property int hideDelay: 450
 property color accent: "#0A84FF"
 property bool iconTint: false
 property string iconTintColor: "#0a84ff"
 property real iconTintStrength: 1.0
 property string fontFamily: "Open Runde"
 function fontForWeight(w, f) {{ return Number(w) >= 600 ? "Open Runde Semibold" : f; }}
{logic}
 property var items: []
 property var itemMap: ({{}})
 property var menuItems: {json.dumps(J["menu"])}
 property int appCount: {len(J["items"]) - seps}
 property int sepCount: {seps}
 readonly property real totalW0: Math.max(0, appCount * (iconSize + spacing) + sepCount * (sepWidth + spacing) - spacing)
 readonly property int leaveMs: 340
 property var launching: ({{}})
 property bool trashFull: {json.dumps(any(m["label"] == "Empty Trash" and not m["disabled"] for m in J["menu"]))}
 property var busyMonitors: ({{}})
 property var monData: []
 property var glassClients: []
 property bool previewHold: true
 property bool glassHold: false
 property var hub: null
 property var bar: ({{ menuBorderColor: {edge}, glassVideo: "", gaming: false, screenCovered: ({{}}) }})
 readonly property bool liquidActive: dockStyle === "liquid"
 readonly property bool dockGlassNew: true
 property string dockGlassState: "ready"
 property string glassState: "ready"
 readonly property url dockGlassUrl: "file://{os.path.expanduser("~/.config/macdock/dockglass.frag.qsb")}"
 function wallpaperFor(n) {{ return wallpaperPath; }}
 function fileUrl(p) {{ return p === "" ? "" : "file://" + encodeURI(p); }}
 function iconSrc(icon) {{ if (!icon) return Quickshell.iconPath("application-x-executable"); if (icon.charAt(0) === "/") return "file://" + icon; return Quickshell.iconPath(icon, "application-x-executable"); }}
 function cellIconSrc(it) {{ if (it && it.special === "trash" && trashFull) {{ var p = Quickshell.iconPath("user-trash-full", true); if (p !== "") return p; }} return iconSrc(it ? it.icon : ""); }}
 function activate() {{}}
 function reorderPinned() {{}}
 function menuFor() {{ return []; }}
 ListModel {{ id: dockModel }}
 Component.onCompleted: {{ var m = {{}}, l = {json.dumps(J["items"])}; for (var i of l) m[i.key] = i; itemMap = m; items = l; for (var j of l) dockModel.append({{ key: j.key }}); }}
 PanelWindow {{ id: outer
  WlrLayershell.layer: WlrLayer.Background
  WlrLayershell.namespace: "macshell-rs-reference"
  exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }}
  color: "transparent"
  mask: Region {{}}
  Item {{ id: all; anchors.fill: parent
   Item {{ id: win
    property var modelData: ({{ name: "X", x: 0, y: 0, width: 1600, height: 900 }})
    anchors {{ left: parent.left; right: parent.right; bottom: parent.bottom }}
    height: root.windowHeight
    Item {{ id: tearWin; visible: false }}
    Item {{ id: tearGhost; visible: false; property real liftRaw: 0; property real offY: 0; property real zoom: 1; property real wob: 0; property bool isWin: false }}
    Item {{ id: gsv; visible: false }}
    Item {{ id: oldSnap; visible: false; property bool shown: false }}
    Item {{ id: oldSv; visible: false; property var captureSource: null }}
    NumberAnimation {{ id: oldOut }}
    {ui}
   }}
  }}
 }}
 Timer {{ interval: 900; running: {json.dumps(mode in ("menu", "trash"))}; onTriggered: ui.openAt({json.dumps("__trash" if mode == "trash" else J["key"])}) }}
 Timer {{ interval: 2300; running: true; onTriggered: all.grabToImage(r => {{ console.log("saved", r.saveToFile("{png}")); Qt.quit(); }}, Qt.size(1600, 900)) }}
}}'''
for k in keys: q = re.sub(rf"(?m)^(\s*property \w+ {k}: )[^/\n]*", lambda m: m[1] + json.dumps(S[k]) + " ", q, count=1)
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in ("MenuBorder.qml", "CornerBorder.qml", "DockGlassPanel.qml", "LiveWall.qml", "GlassShape.js", "I18n.js", "Fonts.js"): shutil.copy(src + f, out)
for f in ("lang", "assets"): shutil.copytree(src + f, out + "/" + f)
open(out + "/shell.qml", "w").write(q)
