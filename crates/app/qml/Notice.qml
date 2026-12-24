import QtQuick
import QtQuick.Controls

// Tinted notice box with an optional action button. Shared by every
// view; pass the palette-derived theme in.
Rectangle {
    id: notice

    required property var theme

    width: parent.width
    radius: 8
    property string text: ""
    property color tint
    property string actionText: ""
    signal actionClicked()

    color: Qt.rgba(tint.r, tint.g, tint.b, 0.12)
    border.width: 1
    border.color: Qt.rgba(tint.r, tint.g, tint.b, 0.55)

    Column {
        anchors.fill: parent
        anchors.margins: 12
        spacing: 8
        SelectableText {
            theme: notice.theme
            text: notice.text
            color: notice.tint
            width: parent.width
        }
        ThemeButton {
            visible: notice.actionText.length > 0
            anchors.horizontalCenter: parent.horizontalCenter
            text: notice.actionText
            onClicked: notice.actionClicked()
        }
    }
}