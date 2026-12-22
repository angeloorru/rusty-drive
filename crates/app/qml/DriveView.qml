import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

// The window shows exactly one of two panels:
//  - setup (no pair configured): choose the local + remote folder
//  - status (configured): sync state, folder pair, last result, actions
// The OS folder + tray indicator are the interface; this window is only
// for setup and status.
Item {
    id: root

    required property var appController
    property string stateJson: "{}"
    property var ui: JSON.parse(root.stateJson)
    property var sync: root.ui.sync || ({})
    property string pendingLocalPath: ""
    property string pendingRemotePath: "/my-files"
    property bool changePanelVisible: false
    // Problem states show the warning glyph instead of a green check.
    property bool isProblem: root.sync.status === "error" || root.sync.status === "offline" || root.sync.status === "warning"

    // ---- Setup: choose the local folder + remote folder ----
    Rectangle {
        visible: root.sync.status === "unconfigured"
        anchors.fill: parent
        color: "transparent"

        Column {
            anchors.centerIn: parent
            spacing: 16
            width: 480

            Text {
                text: qsTr("Sync a folder with Proton Drive")
                font.pixelSize: 24
                anchors.horizontalCenter: parent.horizontalCenter
            }
            Text {
                width: parent.width
                wrapMode: Text.WordWrap
                horizontalAlignment: Text.AlignHCenter
                color: "#555"
                text: qsTr("Choose a folder on your computer. It becomes a two-way synced folder: add or remove files with Dolphin or any file manager and they sync to Proton Drive, and changes from your other devices appear in it too.")
            }
            Row {
                spacing: 8
                anchors.horizontalCenter: parent.horizontalCenter
                TextField {
                    id: localField
                    width: 340
                    text: root.pendingLocalPath
                    placeholderText: qsTr("Local folder, e.g. /home/you/ProtonDrive")
                    onTextChanged: root.pendingLocalPath = text
                }
                Button {
                    text: qsTr("Choose…")
                    onClicked: localFolderDialog.open()
                }
            }
            Row {
                spacing: 8
                anchors.horizontalCenter: parent.horizontalCenter
                TextField {
                    id: remoteField
                    width: 340
                    text: root.pendingRemotePath
                    placeholderText: qsTr("Remote folder, e.g. /my-files/Synced")
                    onTextChanged: root.pendingRemotePath = text
                }
                Button {
                    text: qsTr("Use whole My Files")
                    onClicked: {
                        root.pendingRemotePath = "/my-files"
                        remoteField.text = "/my-files"
                    }
                }
            }
            Label {
                visible: !!root.ui.error
                text: root.ui.error || ""
                color: "#b00020"
                wrapMode: Text.WordWrap
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
            }
            Button {
                text: qsTr("Start syncing")
                anchors.horizontalCenter: parent.horizontalCenter
                enabled: root.pendingLocalPath.length > 0 && root.pendingRemotePath.length > 0
                onClicked: root.appController.setPair(root.pendingLocalPath, root.pendingRemotePath)
            }
        }
    }

    // ---- Configured: status view ----
    Rectangle {
        visible: root.sync.status !== "unconfigured" && !root.changePanelVisible
        anchors.fill: parent
        color: "transparent"

        Column {
            anchors.centerIn: parent
            spacing: 16
            width: 460

            Text {
                text: root.isProblem ? "⚠" : "✓"
                font.pixelSize: 48
                anchors.horizontalCenter: parent.horizontalCenter
                color: root.isProblem ? "#b00020" : "#208000"
            }
            Text {
                text: qsTr("Syncing")
                font.pixelSize: 22
                anchors.horizontalCenter: parent.horizontalCenter
            }
            Text {
                text: (root.sync.local_root || "?") + "  ⇄  " + (root.sync.remote_root || "?")
                elide: Text.ElideMiddle
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
                color: "#555"
            }
            Text {
                text: root.sync.last_result || ""
                width: parent.width
                wrapMode: Text.WordWrap
                horizontalAlignment: Text.AlignHCenter
                color: root.isProblem ? "#b00020" : "#555"
            }

            // CLI freshness notice: the wrapper's tested CLI version is
            // compiled in; warn when the installed CLI differs.
            Rectangle {
                visible: root.ui.cli_freshness === "outdated" || root.ui.cli_freshness === "newer"
                width: parent.width
                radius: 6
                color: root.ui.cli_freshness === "outdated" ? "#fdecea" : "#fff4ce"
                border.color: root.ui.cli_freshness === "outdated" ? "#b00020" : "#b58900"
                Column {
                    anchors.margins: 10
                    anchors.fill: parent
                    spacing: 6
                    Text {
                        width: parent.width
                        wrapMode: Text.WordWrap
                        horizontalAlignment: Text.AlignHCenter
                        color: root.ui.cli_freshness === "outdated" ? "#8a1c1c" : "#6b5200"
                        text: root.ui.cli_freshness === "outdated"
                            ? qsTr("The installed Proton Drive CLI (%1) is older than the version this app was tested with (%2). Please update the CLI.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                            : qsTr("The installed Proton Drive CLI (%1) is newer than the tested version (%2). It should keep working, but new changes are untested.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                    }
                    Button {
                        visible: root.ui.cli_freshness === "outdated"
                        anchors.horizontalCenter: parent.horizontalCenter
                        text: qsTr("Open download page")
                        onClicked: root.appController.openDownloadPage()
                    }
                }
            }
            Row {
                anchors.horizontalCenter: parent.horizontalCenter
                spacing: 8
                Button {
                    text: qsTr("Sync now")
                    onClicked: root.appController.syncNow()
                }
                Button {
                    text: qsTr("Open folder")
                    onClicked: root.appController.openLocalFolder()
                }
            }
            CheckBox {
                anchors.horizontalCenter: parent.horizontalCenter
                text: qsTr("Start at login")
                checked: !!root.sync.autostart
                onToggled: root.appController.setAutostart(checked)
            }
            Row {
                anchors.horizontalCenter: parent.horizontalCenter
                spacing: 8
                Button {
                    text: qsTr("Change…")
                    onClicked: {
                        root.pendingLocalPath = root.sync.local_root || ""
                        root.pendingRemotePath = root.sync.remote_root || "/my-files"
                        root.changePanelVisible = true
                    }
                }
                Button {
                    text: qsTr("Quit")
                    onClicked: root.appController.requestQuit()
                }
            }
        }
    }

    // ---- Re-picking the pair: setup fields over the status view ----
    Rectangle {
        visible: root.changePanelVisible
        anchors.fill: parent
        color: "#eef4ee"

        Column {
            anchors.centerIn: parent
            spacing: 16
            width: 480

            Text {
                text: qsTr("Change sync folders")
                font.pixelSize: 22
                anchors.horizontalCenter: parent.horizontalCenter
            }
            Row {
                spacing: 8
                anchors.horizontalCenter: parent.horizontalCenter
                TextField {
                    id: changeLocalField
                    width: 340
                    text: root.pendingLocalPath
                    onTextChanged: root.pendingLocalPath = text
                }
                Button {
                    text: qsTr("Choose…")
                    onClicked: localFolderDialog.open()
                }
            }
            Row {
                spacing: 8
                anchors.horizontalCenter: parent.horizontalCenter
                TextField {
                    id: changeRemoteField
                    width: 340
                    text: root.pendingRemotePath
                    onTextChanged: root.pendingRemotePath = text
                }
                Button {
                    text: qsTr("Use whole My Files")
                    onClicked: {
                        root.pendingRemotePath = "/my-files"
                        changeRemoteField.text = "/my-files"
                    }
                }
            }
            Label {
                visible: !!root.ui.error
                text: root.ui.error || ""
                color: "#b00020"
                wrapMode: Text.WordWrap
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
            }
            Row {
                anchors.horizontalCenter: parent.horizontalCenter
                spacing: 8
                Button {
                    text: qsTr("Start syncing")
                    enabled: root.pendingLocalPath.length > 0 && root.pendingRemotePath.length > 0
                    onClicked: {
                        root.changePanelVisible = false
                        root.appController.setPair(root.pendingLocalPath, root.pendingRemotePath)
                    }
                }
                Button {
                    text: qsTr("Cancel")
                    onClicked: root.changePanelVisible = false
                }
            }
        }
    }

    // FolderDialog returns a file:// URL, not a path.
    function fromFileUrl(u) {
        var s = String(u).replace(/^file:\/\//, "")
        try {
            return decodeURIComponent(s)
        } catch (e) {
            return s
        }
    }

    FolderDialog {
        id: localFolderDialog
        title: qsTr("Choose the folder to sync")
        onAccepted: {
            root.pendingLocalPath = root.fromFileUrl(selectedFolder)
            localField.text = root.pendingLocalPath
            changeLocalField.text = root.pendingLocalPath
        }
    }
}
