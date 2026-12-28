#!/usr/bin/env python3
"""Build a Quickshell config that renders the ORIGINAL Clock app, its banner and the About window to PNGs.
make_clock.py OUTDIR PNGPREFIX LIST.json dark|light 24|12
LIST.json: [now_ms, [[world|alarms|stopwatch|timers|banner|about, STATE.json, city|alarm|edit|-], ...]]; writes PNGPREFIX<i>.png.
Compare with `macbar-rs --render-app`. The copy can neither save anything nor ring."""
import json, os, re, shutil, sys
out, png, lst, look, h = sys.argv[1:6]
src = os.path.expanduser("~/.config/quickshell/MacShell/")
SD = json.load(open(os.path.expanduser("~/.config/macdock/settings.json")))
now, L = json.load(open(lst))
base = os.path.dirname(os.path.abspath(lst))
def cut(s, start, new):
    "replace the block that begins at `start` (up to its closing brace)"
    i = s.index(start); j = s.index("{", i); n = 0
    for k in range(j, len(s)):
        n += {"{": 1, "}": -1}.get(s[k], 0)
        if n == 0: return s[:i] + new + s[k + 1:]
def item(s, start, w, h):
    "a window becomes an item of the picture"
    i = s.index(start); e = s.index("Rectangle {", i); head = s[i:e]
    head = re.sub(r"\b(Window|PanelWindow) \{", "Item {\n parent: root.place\n property bool active: true\n function raise() {}\n function requestActivate() {}\n function startSystemMove() {}\n function startSystemResize(e) {}\n function showNormal() {}\n function showFullScreen() {}\n property int visibility: 0\n property color color", head, count=1)
    return s[:i] + head + s[e:]
if os.path.isdir(out): shutil.rmtree(out)
os.makedirs(out)
for f in os.listdir(src):
    if f in ("shell.qml", "MacBar.qml", "MacDock.qml", "Desktop.qml", "MacWidgets.qml", "ClockApp.qml", "AboutApp.qml"): continue
    (shutil.copytree if os.path.isdir(src + f) else shutil.copy)(src + f, out + "/" + f)

c = open(src + "ClockApp.qml").read()
c = cut(c, "function saveNow()", "function saveNow() {}")
c = cut(c, "function ring(r)", "function ring(r) {}")
c = cut(c, "Process { id: ringProc }", "QtObject { id: ringProc; property bool running: false }")
c = cut(c, "function check()", "function check() {}")
c = c.replace("property real nowMs: Date.now()", "property real nowMs: %d" % now, 1).replace("root.nowMs = Date.now();", "", 1)
c = c.replace('path: root.home + "/.config/macshell/clock.json"', "path: root.stateFile", 1).replace('/.config/macshell/components.json"', '/.config/macshell/none-such.json"', 1)
i = c.index("PanelWindow {", c.index("RINGING BANNER")); e = c.index("Rectangle {", i)
c = c[:i] + "Item {\n id: banner\n parent: root.place\n width: 372; height: 96\n visible: root.page === \"banner\"\n" + c[e:]
i = c.index("    Window {\n        id: win\n"); e = c.index("QtObject {", i)
c = c[:i] + '''    Item {
        id: win
        parent: root.place
        width: 780; height: 540
        visible: root.page !== "banner"
        property bool active: true
        property int visibility: 0
        property int tab: 1
        property string sheet: ""
        property var editing: null
        function raise() {} function requestActivate() {} function startSystemMove() {} function startSystemResize(e) {} function showNormal() {} function showFullScreen() {}
        Timer { interval: 500; running: true; onTriggered: {
            if (root.page === "banner") { root.ringing = root.wanted; return; }
            win.tab = ["world", "alarms", "stopwatch", "timers"].indexOf(root.page);
            if (root.sheetName === "edit") { win.editing = root.alarms[0]; win.sheet = "alarm"; } else if (root.sheetName !== "-") win.sheet = root.sheetName;
        } }
        ''' + c[e:]
c = c.replace("    id: root\n", '    id: root\n    property Item place\n    property string stateFile\n    property string page\n    property string sheetName\n    property var wanted: null\n    readonly property Item shot: page === "banner" ? banner : win\n', 1)
c = re.sub(r"(?m)^    IpcHandler \{", "    component Unused: IpcHandler {", c)
open(out + "/ClockApp.qml", "w").write(c)

a = open(src + "AboutApp.qml").read()
a = cut(a, "            id: floatTimer", "            id: floatTimer }\n property var unused: QtObject {") if False else a
i = a.index("    Window {\n        id: win\n"); e = a.index("QtObject {", a.index("Shortcut {", i))
a = a[:i] + '''    Item {
        id: win
        parent: root.place
        readonly property real uiS: 1
        readonly property int wantH: Math.round(Math.ceil(content.implicitHeight) + 40 + 26)
        width: 300; height: wantH
        property bool active: true
        function raise() {} function requestActivate() {} function startSystemMove() {}
        Component.onCompleted: root.refresh()
        ''' + a[e:]
a = a.replace("    id: root\n", "    id: root\n    property Item place\n    readonly property Item shot: win\n", 1)
a = re.sub(r"(?m)^    IpcHandler \{", "    component Unused: IpcHandler {", a)
open(out + "/AboutApp.qml", "w").write(a)

J = json.dumps
kids = []
for i, (page, st, sheet) in enumerate(L):
    if page == "about": kids.append(f"  AboutApp {{ id: c{i}; place: all; hub: theHub }}"); continue
    state = os.path.join(base, st + ".json")
    ring = json.load(open(state)).get("ringing")
    kids.append(f"  ClockApp {{ id: c{i}; place: all; hub: theHub; page: {J(page)}; sheetName: {J(sheet)}; stateFile: {J(state)}; wanted: ({J(ring)}) }}")
edge = os.environ.get("EDGE", '"#8A9AB5"')
open(out + "/shell.qml", "w").write(f'''import QtQuick
import Quickshell
import Quickshell.Wayland
ShellRoot {{ id: root
 FontLoader {{ source: "assets/fonts/OpenRunde-Regular.otf" }}
 FontLoader {{ source: "assets/fonts/OpenRunde-Semibold.otf" }}
 QtObject {{ id: theHub
  property string boldFontFamily: "Open Runde Semibold"
  property var dock: QtObject {{ property bool darkMode: {J(look == "dark")}; property string fontFamily: "Open Runde"; property color accent: {J(SD.get("accent", "#0A84FF"))}; property string glassState: "ready"; property bool settingsGlass: true
   property url glassShaderUrl: "file://{os.path.expanduser('~/.config/macbar/liquidglass.frag.qsb')}"; property real glassLiquid: {SD.get("glassLiquid", 1)}; property real glassRim: {SD.get("glassRim", .45)}; property real glassGrain: 0; property real glassOpacity: {SD.get("glassOpacity", .42)}; function startGlass() {{}} }}
  property var bar: QtObject {{ property bool darkMode: {J(look == "dark")}; property bool use24h: {J(h == "24")}; property real uiScale: 1; property string terminal: "true"; property color menuBorderColor: {edge} }}
 }}
 PanelWindow {{ WlrLayershell.layer: WlrLayer.Background; WlrLayershell.namespace: "macshell-rs-reference"; exclusionMode: ExclusionMode.Ignore
  anchors {{ left: true; right: true; top: true; bottom: true }} color: "transparent"; mask: Region {{}}
  Item {{ id: all; anchors.fill: parent }} }}
{chr(10).join(kids)}
 property var them: [{", ".join(f"c{i}" for i in range(len(L)))}]
 function next(i) {{
  if (i >= them.length) {{ console.log("all saved"); Qt.quit(); return; }}
  var s = them[i].shot;
  s.grabToImage(r => {{ r.saveToFile("{png}" + i + ".png"); root.next(i + 1); }}, Qt.size(s.width, s.height));
 }}
 Timer {{ interval: 3500; running: true; onTriggered: root.next(0) }}
}}''')
