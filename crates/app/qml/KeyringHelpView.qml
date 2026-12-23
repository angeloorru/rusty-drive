import QtQuick
import QtQuick.Controls

// Keyring-help screen: the CLI stores the account session in the system
// keyring (Secret Service), and none was reachable, so signing in would
// fail. Explains how to enable one. Same card layout and theme-derived
// colors as the sign-in and CLI-missing views.
Item {
    id: root

    required property var appController
    required property var theme
    property var appState: ({})
    property var ui: root.appState || ({})

    // Text the user can select and copy (same pattern as the other views).
    component SelectableText: Item {
        id: sel
        width: parent.width
        implicitHeight: label.implicitHeight
        property alias text: label.text
        property alias color: label.color
        property alias font: label.font
        property alias horizontalAlignment: label.horizontalAlignment

        Text {
            id: label
            anchors.fill: parent
            width: parent.width
            wrapMode: Text.WordWrap
            color: theme.muted
            // Hidden while a selection is active: the editor renders the
            // text itself then, so the label's glyphs do not show through
            // the translucent selection highlight and look doubled.
            visible: editor.selectedText.length === 0
        }
        TextEdit {
            id: editor
            anchors.fill: parent
            readOnly: true
            selectByMouse: true
            persistentSelection: true
            textFormat: TextEdit.PlainText
            wrapMode: TextEdit.Wrap
            text: label.text
            font: label.font
            // Transparent while the label renders the text; opaque during
            // a selection so the text stays readable outside the highlight.
            color: editor.selectedText.length === 0 ? "transparent" : label.color
            // Match the label's alignment so the text does not jump when
            // the editor takes over rendering during a selection.
            horizontalAlignment: label.horizontalAlignment
            selectedTextColor: editor.palette.highlightedText
            activeFocusOnPress: false
        }
    }

    // Tinted notice box with an optional action button.
    component Notice: Rectangle {
        id: notice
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
                text: notice.text
                color: notice.tint
                width: parent.width
            }
            Button {
                visible: notice.actionText.length > 0
                anchors.horizontalCenter: parent.horizontalCenter
                text: notice.actionText
                onClicked: notice.actionClicked()
            }
        }
    }

    // Numbered step in the "Enable a keyring provider" list.
    component StepRow: Row {
        id: step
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

    Flickable {
        anchors.fill: parent
        contentWidth: Math.max(width, 600)
        contentHeight: card.y + card.height + 40
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        Rectangle {
            id: card
            anchors.top: parent.top
            anchors.topMargin: 36
            anchors.horizontalCenter: parent.horizontalCenter
            width: 560
            radius: 12
            color: theme.card
            border.color: theme.border
            border.width: 1

            Column {
                anchors.fill: parent
                anchors.margins: 32
                spacing: 18

                // ---- Brand + heading ----
                Column {
                    width: parent.width
                    spacing: 12
                    Rectangle {
                        width: 64
                        height: 64
                        radius: 14
                        anchors.horizontalCenter: parent.horizontalCenter
                        color: theme.accentBg
                        border.width: 1
                        border.color: Qt.rgba(theme.accent.r, theme.accent.g, theme.accent.b, 0.4)
                        Text {
                            anchors.centerIn: parent
                            text: qsTr("RD")
                            font.pixelSize: 22
                            font.bold: true
                            color: theme.accent
                        }
                    }
                    Text {
                        text: qsTr("System keyring unavailable")
                        font.pixelSize: 24
                        font.bold: true
                        color: theme.text
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                    }
                    Text {
                        text: qsTr("The CLI stores your session in the system keyring (Secret Service). No provider was found on this session, so signing in would fail.")
                        font.pixelSize: 13
                        color: theme.muted
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.WordWrap
                    }
                }

                // ---- Probe errors ----
                Notice {
                    visible: !!root.ui.error
                    tint: theme.error
                    text: root.ui.error || ""
                    actionText: qsTr("Retry")
                    onActionClicked: root.appController.initialize()
                }

                // ---- Primary action ----
                Button {
                    width: parent.width
                    text: qsTr("Retry")
                    highlighted: true
                    onClicked: root.appController.initialize()
                }

                // ---- Divider ----
                Rectangle {
                    width: parent.width
                    height: 1
                    color: theme.border
                }

                // ---- Enable a keyring provider ----
                Column {
                    width: parent.width
                    spacing: 10
                    Text {
                        text: qsTr("Enable a keyring provider")
                        font.pixelSize: 13
                        font.bold: true
                        color: theme.text
                    }
                    StepRow {
                        number: 1
                        title: qsTr("GNOME Keyring")
                        description: qsTr("Install gnome-keyring and make sure it is unlocked (usually unlocked automatically at login via PAM).")
                    }
                    StepRow {
                        number: 2
                        title: qsTr("KWallet")
                        description: qsTr("Install kwallet and kwallet-pam.")
                    }
                }
            }
        }
    }
}