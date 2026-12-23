import QtQuick
import QtQuick.Controls

Item {
    id: root

    required property var appController
    required property var theme
    property var appState: ({})
    property var ui: root.appState || ({})

    Column {
        anchors.centerIn: parent
        spacing: 16
        width: 520

        Text {
            text: qsTr("System keyring unavailable")
            font.pixelSize: 24
            anchors.horizontalCenter: parent.horizontalCenter
        }

        Text {
            width: parent.width
            wrapMode: Text.WordWrap
            color: theme.muted
            text: qsTr("The command-line client stores your session in the system keyring (Secret Service). No provider was found on this session, so signing in would fail.\n\nPlease enable one of the following:\n• GNOME Keyring: install gnome-keyring and make sure it is unlocked (usually unlocked automatically at login via PAM)\n• KWallet: install kwallet and kwallet-pam\n\nThen press Retry.")
        }

        Button {
            text: qsTr("Retry")
            anchors.horizontalCenter: parent.horizontalCenter
            onClicked: root.appController.initialize()
        }
    }
}
