import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs

Item {
    id: root

    // The AppController instance is passed in from Main.qml.
    required property var appController
    required property var theme
    property var appState: ({})
    property var ui: root.appState || ({})

    Column {
        anchors.centerIn: parent
        spacing: 16
        width: 520

        Text {
            text: qsTr("Command-line client not found")
            font.pixelSize: 24
            anchors.horizontalCenter: parent.horizontalCenter
        }

        Text {
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
            color: theme.muted
            text: qsTr("This app is a graphical interface for the official command-line client. Please install the client first and try again, or point the app at an already installed binary.")
        }

        Row {
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: 12

            Button {
                text: qsTr("Open download page")
                onClicked: root.appController.openDownloadPage()
            }

            Button {
                text: qsTr("Locate binary…")
                onClicked: fileDialog.open()
            }
        }

        Text {
            visible: root.ui.error
            text: root.ui.error || ""
            color: theme.error
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
        }
    }

    FileDialog {
        id: fileDialog
        title: qsTr("Locate proton-drive")
        onAccepted: root.appController.setCliPath(selectedFile)
    }
}
