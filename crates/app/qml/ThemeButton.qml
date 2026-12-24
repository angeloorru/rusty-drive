import QtQuick
import QtQuick.Controls

// Shared button for every view. Based on AbstractButton so keyboard
// activation (Tab, Space, Enter) and the accessible role survive while
// the visuals stay fully ours: no desktop style can override, hide, or
// fail to instantiate them. Light and dark are decided from the actual
// rendered window color; all state colors follow the window palette.
AbstractButton {
    id: btn
    property bool primary: false
    activeFocusOnTab: true
    implicitWidth: label.implicitWidth + 32
    implicitHeight: 36
    Accessible.role: Accessible.Button
    Accessible.name: label.text
    // Deterministic keyboard activation: the attached handlers accept
    // the event so the base class does not also fire (double clicks).
    Keys.onSpacePressed: {
        btn.clicked()
        event.accepted = true
    }
    Keys.onEnterPressed: {
        btn.clicked()
        event.accepted = true
    }
    Keys.onReturnPressed: {
        btn.clicked()
        event.accepted = true
    }

    // Palette reads are all guarded: the component can be instantiated
    // outside a window (smoke views, detached overlays).
    readonly property color windowColor: btn.Window.window
        ? btn.Window.window.palette.window : "#ffffff"
    readonly property color baseColor: btn.Window.window
        ? btn.Window.window.palette.base : "#ffffff"
    readonly property color textColor: btn.Window.window
        ? btn.Window.window.palette.text : "#000000"
    readonly property color placeholderColor: btn.Window.window
        ? btn.Window.window.palette.placeholderText : Qt.rgba(0, 0, 0, 0.4)
    readonly property bool darkFace:
        (0.299 * windowColor.r + 0.587 * windowColor.g + 0.114 * windowColor.b) < 0.5
    readonly property color accent: btn.Window.window
        ? btn.Window.window.palette.highlight : "#308cc6"
    readonly property color accentText: {
        const lum = 0.299 * accent.r + 0.587 * accent.g + 0.114 * accent.b
        return lum > 0.6 ? "#000000" : "#ffffff"
    }
    readonly property color faceColor: btn.primary
        ? accent
        : (darkFace ? baseColor : windowColor)
    readonly property color hoverColor: btn.primary
        ? Qt.lighter(accent, 1.1)
        : (darkFace ? Qt.rgba(1, 1, 1, 0.08) : Qt.rgba(0, 0, 0, 0.12))
    readonly property color pressedColor: btn.primary
        ? Qt.darker(accent, 1.15)
        : (darkFace ? Qt.rgba(1, 1, 1, 0.16) : Qt.rgba(0, 0, 0, 0.2))
    readonly property color borderColor: btn.primary
        ? accent
        : (darkFace
           ? Qt.rgba(placeholderColor.r, placeholderColor.g,
                     placeholderColor.b, 0.6)
           : Qt.rgba(0.62, 0.66, 0.71))

    background: Rectangle {
        radius: 5
        color: btn.down ? btn.pressedColor
             : btn.hovered ? btn.hoverColor
             : btn.faceColor
        border.width: btn.activeFocus ? 2 : 1
        // Focus must be clearly visible: secondaries get the accent
        // outline, primaries get a contrasting outline against their
        // accent face (accent-colored on accent would be invisible).
        border.color: btn.activeFocus
            ? (btn.primary ? btn.accentText : btn.accent)
            : btn.borderColor
    }
    contentItem: Text {
        id: label
        text: btn.text
        anchors.fill: parent
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        color: btn.primary
            ? btn.accentText
            : (btn.enabled ? btn.textColor : btn.placeholderColor)
    }
}
