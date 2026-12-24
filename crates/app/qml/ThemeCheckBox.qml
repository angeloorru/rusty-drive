import QtQuick
import QtQuick.Controls

// Theme-drawn checkbox: the platform's light-theme indicator is too
// faint to read, so the box is drawn from the palette like the buttons.
// Accent-filled with a check glyph when on, card face with a visible
// control border when off. TabFocus keeps it keyboard-reachable while
// a mouse click takes no focus, so no style draws a focus ring around
// the label after a click.
CheckBox {
    id: box
    required property var theme
    focusPolicy: Qt.TabFocus
    leftPadding: 0

    readonly property color accentText: {
        const lum = 0.299 * theme.accent.r + 0.587 * theme.accent.g + 0.114 * theme.accent.b
        return lum > 0.6 ? "#000000" : "#ffffff"
    }

    indicator: Rectangle {
        implicitWidth: 18
        implicitHeight: 18
        radius: 4
        x: box.leftPadding
        y: box.topPadding + (box.availableHeight - height) / 2
        color: box.checked ? theme.accent : theme.card
        border.width: 1
        border.color: box.checked ? theme.accent : theme.controlBorder
        Text {
            visible: box.checked
            anchors.centerIn: parent
            text: "✓"
            font.pixelSize: 12
            color: box.accentText
        }
    }
    contentItem: Text {
        text: box.text
        font: box.font
        color: theme.text
        verticalAlignment: Text.AlignVCenter
        leftPadding: box.indicator.width + box.spacing
    }
}
