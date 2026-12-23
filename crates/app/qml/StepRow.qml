import QtQuick

// Numbered step row: accent badge + title + description. Shared by
// every view; pass the palette-derived theme in.
Row {
    id: step

    required property var theme

    width: parent.width
    spacing: 12
    property int number
    property string title: ""
    property string description: ""

    Rectangle {
        width: 22
        height: 22
        radius: 11
        color: theme.accentBg
        border.width: 1
        border.color: Qt.rgba(theme.accent.r, theme.accent.g, theme.accent.b, 0.55)
        Text {
            anchors.centerIn: parent
            text: step.number
            font.pixelSize: 12
            font.bold: true
            color: theme.accent
        }
    }
    Column {
        width: step.width - 22 - step.spacing
        spacing: 2
        Text {
            text: step.title
            font.pixelSize: 13
            font.bold: true
            color: theme.text
            width: parent.width
            wrapMode: Text.WordWrap
        }
        Text {
            text: step.description
            font.pixelSize: 12
            color: theme.muted
            width: parent.width
            wrapMode: Text.WordWrap
        }
    }
}