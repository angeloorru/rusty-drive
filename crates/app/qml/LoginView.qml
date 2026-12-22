import QtQuick
import QtQuick.Controls

Item {
    id: root

    required property var appController
    property string stateJson: "{}"
    property var ui: JSON.parse(root.stateJson)

    Column {
        anchors.centerIn: parent
        spacing: 16
        width: 520

        Text {
            text: qsTr("Proton Drive")
            font.pixelSize: 30
            anchors.horizontalCenter: parent.horizontalCenter
        }

        Text {
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
            color: "#555"
            text: qsTr("Sign in with your Proton account. Your browser opens for sign-in; your password never enters this app. The session is stored securely in your system keyring.")
        }

        Button {
            anchors.horizontalCenter: parent.horizontalCenter
            text: root.ui.busy ? qsTr("Waiting for sign-in…") : qsTr("Sign in with Proton")
            enabled: !root.ui.busy
            onClicked: root.appController.beginLogin()
        }

        Button {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: !!root.ui.loginUrl
            text: qsTr("Open sign-in page")
            onClicked: root.appController.openLoginUrl()
        }

        Button {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: root.ui.busy
            text: qsTr("Cancel")
            onClicked: root.appController.cancelLogin()
        }

        BusyIndicator {
            anchors.horizontalCenter: parent.horizontalCenter
            running: root.ui.busy
        }

        Text {
            visible: !!root.ui.error
            text: root.ui.error || ""
            color: "#b00020"
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
        }

        Text {
            visible: !!root.ui.cliVersion && root.ui.cliUntested
            text: qsTr("Warning: untested CLI version %1; some features may not work.").arg(root.ui.cliVersion || "")
            color: "#8a6d00"
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
        }
    }
}
