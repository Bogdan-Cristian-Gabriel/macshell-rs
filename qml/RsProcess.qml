import QtQuick
import Quickshell.Io

// Process look-alike: asks macshelld for `topic`; runs `command` itself when the daemon can't answer.
Item {
    id: p
    visible: false
    property string topic: ""
    property var topicArgs: []
    property int commandArgs: -1       // >= 0: the topic's arguments are command.slice(commandArgs)
    property var command: []
    property bool running: false
    property QtObject stdout: null
    property int turn: 0               // answers to a cancelled or timed-out query are dropped

    onRunningChanged: {
        turn++;
        watchdog.stop();
        if (!running) { real.running = false; return; }
        var t = turn;
        watchdog.restart();
        if (!RsDaemon.request(topic, commandArgs >= 0 ? command.slice(commandArgs) : topicArgs, r => {
            if (t !== p.turn) return;
            if (r === null) p.fallback(); else p.deliver(r);
        })) fallback();
    }
    function fallback() { watchdog.stop(); real.command = command; real.running = true; }
    function deliver(s) {
        if (stdout) { stdout.text = s; stdout.streamFinished(); }
        running = false;
    }
    Timer { id: watchdog; interval: 8000; onTriggered: { p.turn++; p.fallback(); } }
    Process {
        id: real
        property string out: ""
        stdout: StdioCollector { onStreamFinished: real.out = text }
        onRunningChanged: {
            if (running) { out = ""; return; }
            if (p.running) p.deliver(out);
        }
    }
}
