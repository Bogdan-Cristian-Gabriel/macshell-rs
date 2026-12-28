pragma Singleton
import QtQuick
import Quickshell
import Quickshell.Io

// The macshelld helper process: one per shell, shared by every RsProcess.
Singleton {
    id: d
    property bool ready: false
    property int serial: 0
    property int fails: 0
    property var pending: ({})        // id → callback(text | null)

    // false = not available, the caller runs its original command
    function request(topic, args, cb) {
        if (!ready) return false;
        var id = ++serial;
        pending[id] = cb;
        proc.write(JSON.stringify([id, topic].concat(args.map(String))) + "\n");
        return true;
    }
    function failAll() {
        var p = pending;
        pending = ({});
        for (var k in p) p[k](null);
    }
    Process {
        id: proc
        running: true
        stdinEnabled: true
        command: [Quickshell.env("HOME") + "/.local/bin/macshelld", "serve"]
        stdout: SplitParser {
            onRead: data => {
                var r;
                try { r = JSON.parse(data); } catch (e) { return; }
                if (r[0] === 0) { d.ready = true; return; }
                var cb = d.pending[r[0]];
                delete d.pending[r[0]];
                if (cb) cb(r[1]);
            }
        }
        onRunningChanged: {
            if (running) return;
            d.ready = false;
            d.failAll();
            if (++d.fails < 5) retry.restart();
        }
    }
    Timer { id: retry; interval: 5000; onTriggered: proc.running = true }
}
