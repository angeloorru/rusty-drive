import QtQuick

// Shared button for every view. Built from plain items only (the same
// pattern as the option rows), so no desktop style can override, hide,
// or fail to instantiate it. Light and dark are decided from the actual
// rendered window color; all state colors follow the window palette.
Item {
    id: root
    height: 36
    property bool primary: false
    property alias text: label.text
    signal clicked()

    readonly property color windowColor: root.Window.window
        ? root.Window.window.palette.window : "#ffffff"
    readonly property color baseColor: root.Window.window
        ? root.Window.window.palette.base : "#ffffff"
    readonly property bool darkFace:
        (0.299 * windowColor.r + 0.587 * windowColor.g + 0.114 * windowColor.b) < 0.5
    readonly property color accent: root.Window.window
        ? root.Window.window.palette.highlight : "#308cc6"
    readonly property color accentText: {
        const lum = 0.299 * accent.r + 0.587 * accent.g + 0.114 * accent.b
        return lum > 0.6 ? "#000000" : "#ffffff"
    }
    readonly property color faceColor: root.primary
        ? accent
        : (darkFace ? baseColor : windowColor)
    readonly property color hoverColor: root.primary
        ? Qt.lighter(accent, 1.1)
        : (darkFace ? Qt.rgba(1, 1, 1, 0.08) : Qt.rgba(0, 0, 0, 0.12))
    readonly property color pressedColor: root.primary
        ? Qt.darker(accent, 1.15)
        : (darkFace ? Qt.rgba(1, 1, 1, 0.16) : Qt.rgba(0, 0, 0, 0.2))
    readonly property color borderColor: root.primary
        ? accent
        : (darkFace
           ? Qt.rgba(root.Window.window.palette.placeholderText.r,
                     root.Window.window.palette.placeholderText.g,
                     root.Window.window.palette.placeholderText.b, 0.6)
           : Qt.rgba(0.62, 0.66, 0.71))

    Rectangle {
        anchors.fill: parent
        radius: 5
        color: mouseArea.pressed ? root.pressedColor
             : mouseArea.containsMouse ? root.hoverColor
             : root.faceColor
        border.width: 1
        border.color: root.borderColor
    }
    Text {
        id: label
        anchors.fill: parent
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        color: root.primary
            ? root.accentText
            : (root.enabled
               ? root.Window.window.palette.text
               : root.Window.window.palette.placeholderText)
    }
    MouseArea {
        id: mouseArea
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: root.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
        onClicked: root.clicked()
    }
}
