import QtQuick
import QtQuick.Controls

// CLI-missing screen: explains that the app is a graphical interface
// for the official CLI and offers install / locate actions. Same card
// layout and theme-derived colors as the sign-in view.
Item {
    id: root

    // The AppController instance is passed in from Main.qml.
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
                        text: qsTr("CLI not found")
                        font.pixelSize: 24
                        font.bold: true
                        color: theme.text
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                    }
                    Text {
                        text: qsTr("This app is a graphical interface for the official CLI: it needs the CLI installed to sign in and sync.")
                        font.pixelSize: 13
                        color: theme.muted
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.WordWrap
                    }
                }

                // ---- Probing or locate errors ----
                Notice {
                    theme: root.theme
                    visible: !!root.ui.error || !!root.appController.pickerError
                    tint: theme.error
                    text: root.ui.error || root.appController.pickerError || ""
                    actionText: qsTr("Retry")
                    onActionClicked: root.appController.initialize()
                }

                // ---- Actions ----
                ThemeButton {
                    width: parent.width
                    primary: true
                    text: qsTr("Open download page")
                    onClicked: root.appController.openDownloadPage()
                }
                // The OS file dialog (freedesktop portal) opens through
                // the controller; the picked path applies immediately.
                ThemeButton {
                    width: parent.width
                    text: qsTr("Locate binary")
                    enabled: !root.appController.pickerOpen
                    onClicked: root.appController.browseCliBinary()
                }

                // ---- Divider ----
                Rectangle {
                    width: parent.width
                    height: 1
                    color: theme.border
                }

                // ---- What to do ----
                Column {
                    width: parent.width
                    spacing: 10
                    Text {
                        text: qsTr("What to do")
                        font.pixelSize: 13
                        font.bold: true
                        color: theme.text
                    }
                    StepRow {
                        theme: root.theme
                        number: 1
                        title: qsTr("Install the CLI")
                        description: qsTr("Download the official CLI from Proton and put the binary anywhere, e.g. ~/.local/bin/proton-drive.")
                    }
                    StepRow {
                        theme: root.theme
                        number: 2
                        title: qsTr("Tell the app where it is")
                        description: qsTr("If the binary is not on your PATH, use Locate binary to point the app at it.")
                    }
                    StepRow {
                        theme: root.theme
                        number: 3
                        title: qsTr("Sign in")
                        description: qsTr("The CLI handles the whole sign-in flow; your password never enters this app.")
                    }
                }
            }
        }
    }
}