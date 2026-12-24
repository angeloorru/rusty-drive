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
                // No action here: the primary Retry button below covers it.
                Notice {
                    theme: root.theme
                    visible: !!root.ui.error
                    tint: theme.error
                    text: root.ui.error || ""
                }

                // ---- Primary action ----
                ThemeButton {
                    width: parent.width
                    primary: true
                    text: qsTr("Retry")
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
                        theme: root.theme
                        number: 1
                        title: qsTr("GNOME Keyring")
                        description: qsTr("Install gnome-keyring and make sure it is unlocked (usually unlocked automatically at login via PAM).")
                    }
                    StepRow {
                        theme: root.theme
                        number: 2
                        title: qsTr("KWallet")
                        description: qsTr("Install kwallet and kwallet-pam.")
                    }
                }
            }
        }
    }
}