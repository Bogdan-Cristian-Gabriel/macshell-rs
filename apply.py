#!/usr/bin/env python3
"""Patch a MacShell config folder to use macshelld.   apply.py DIR [--check | --revert]

Every edit must match exactly once; otherwise nothing is written. Already patched files are left alone.
"""
import re, shutil, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
# file: {process id: RsProcess properties}
T = {
    "shell.qml": {"geoProc": 'topic: "geo"', "wpProc": 'topic: "wallpaper"'},
    "Desktop.qml": {"lsProc": 'topic: "desktop"; commandArgs: 4'},
    "MacBar.qml": {
        "panelToneProc": 'topic: "tone"; commandArgs: 2',
        "barToneProc": 'topic: "tone"; commandArgs: 2',
        "gsettingsSchemeProc": 'topic: "scheme"',
        "awProc": 'topic: "hypr"; topicArgs: ["activewindow"]',
        "wifiProc": 'topic: "wifi"',
        "btProc": 'topic: "bluetooth"',
        "brightProc": 'topic: "brightness"',
        "kbdProc": 'topic: "hypr"; topicArgs: ["devices"]',
        "coverProbe": 'topic: "geo"',
        "gameProbe": 'topic: "hypr"; topicArgs: ["activewindow"]',
    },
    "MacDock.qml": {
        "monListProc": 'topic: "hypr"; topicArgs: ["monitors"]',
        "trashCheckProc": 'topic: "trash"; commandArgs: 4',
        "monProc": 'topic: "hypr"; topicArgs: ["monitors"]',
        "clientProc": 'topic: "hypr"; topicArgs: ["clients"]',
    },
}


def patch(src, procs, name):
    for pid, props in procs.items():
        if re.search(rf"\bRsProcess \{{ {re.escape(props)}\s*\n\s*id: {pid}\b", src):
            continue
        rx = re.compile(rf"\bProcess \{{(\s*\n\s*id: {pid}\b)")
        hits = list(rx.finditer(src))
        if len(hits) != 1:
            sys.exit(f"{name}: {pid} found {len(hits)} times, expected 1; nothing written")
        m = hits[0]
        rest = src[m.end():]
        nxt = re.search(r"\bProcess \{", rest)
        block = rest[: nxt.start()] if nxt else rest
        if "StdioCollector {" not in block:
            sys.exit(f"{name}: {pid} has no StdioCollector; nothing written")
        rest = rest.replace("StdioCollector {", "RsCollector {", 1)
        src = src[: m.start()] + f"RsProcess {{ {props}{m.group(1)}" + rest
    return src


def revert(src):
    src = re.sub(r"\bRsProcess \{ topic: [^\n]*", "Process {", src)
    return src.replace("RsCollector {", "StdioCollector {")


def main():
    args = [a for a in sys.argv[1:] if a not in ("--check", "--revert")]
    back = "--revert" in sys.argv
    if len(args) != 1:
        sys.exit(__doc__)
    d = Path(args[0]).expanduser()
    new = {f: revert((d / f).read_text()) if back else patch((d / f).read_text(), p, f) for f, p in T.items()}
    changed = [f for f in new if new[f] != (d / f).read_text()]
    if "--check" in sys.argv:
        print("would change:", ", ".join(changed) or "nothing")
        return
    for q in [] if back else sorted((HERE / "qml").glob("*.qml")):      # the new types first: the shell reloads on every change
        shutil.copy(q, d / q.name)
    for f in changed:
        tmp = d / (f + ".rs-new")
        tmp.write_text(new[f])
        shutil.copymode(d / f, tmp)
        tmp.replace(d / f)
    if back:
        for q in (HERE / "qml").glob("*.qml"):
            (d / q.name).unlink(missing_ok=True)
    print("changed:", ", ".join(changed) or "nothing")


main()
