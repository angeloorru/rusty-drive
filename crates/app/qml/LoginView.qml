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
            text: qsTr("Rusty Drive")
            font.pixelSize: 30
            anchors.horizontalCenter: parent.horizontalCenter
        }

        Text {
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
            color: theme.muted
            text: qsTr("Sign in to sync your folder. Your browser opens for sign-in; your password never enters this app. The session is stored securely in your system keyring.")
        }

        Button {
            anchors.horizontalCenter: parent.horizontalCenter
            text: root.ui.busy ? qsTr("Waiting for sign-in…") : qsTr("Sign in")
            enabled: !root.ui.busy
            onClicked: root.appController.beginLogin()
        }

        Button {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: !!root.ui.login_url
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
            color: theme.error
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
        }

        Button {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: !!root.ui.error && !root.ui.busy
            text: qsTr("Retry")
            onClicked: root.appController.initialize()
        }

        Text {
            visible: root.ui.cli_freshness === "outdated"
            text: qsTr("The installed command-line client %1 is older than the version this app was tested with (%2). Please update it from the download page before signing in.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
            color: theme.error
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
        }

        Text {
            visible: !!root.ui.cli_version && root.ui.cli_untested && root.ui.cli_freshness !== "outdated"
            text: qsTr("Warning: the installed CLI version %1 is newer than the tested version %2, so some features may not work as expected.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
            color: theme.warn
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
        }
    }
}
