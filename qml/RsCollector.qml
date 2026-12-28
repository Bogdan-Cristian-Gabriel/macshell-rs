import QtQuick

// StdioCollector look-alike that RsProcess can fill
QtObject {
    property string text: ""
    signal streamFinished()
}
