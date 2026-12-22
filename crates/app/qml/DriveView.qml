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
    property var appState: ({})
    property var ui: root.appState || ({})
    property var sync: root.ui.sync || ({})
    property string pendingLocalPath: ""
    property string pendingRemotePath: "/my-files"
    property bool changePanelVisible: false
    // Problem states show the warning glyph instead of a green check.
    property bool isProblem: root.sync.status === "error" || root.sync.status === "offline" || root.sync.status === "warning" || root.sync.status === "paused"

    // Shared form for the setup and "Change…" panels.
    component SyncPairForm: Column {
        id: form
        width: 480
        spacing: 16

        property string heading
        property string description: ""
        property bool showCancel: false
        property string localPath: ""
        property string remotePath: "/my-files"
        property string errorText: ""
        property int headingPixelSize: 22

        signal localEdited(string value)
        signal remoteEdited(string value)
        signal browseRequested()
        signal submitted(string local, string remote)
        signal cancelled()

        Text {
            text: form.heading
            font.pixelSize: form.headingPixelSize
            anchors.horizontalCenter: parent.horizontalCenter
        }
        Text {
            visible: form.description.length > 0
            width: parent.width
            wrapMode: Text.WordWrap
            horizontalAlignment: Text.AlignHCenter
            color: "#555"
            text: form.description
        }
        Row {
            spacing: 8
            anchors.horizontalCenter: parent.horizontalCenter
            TextField {
                width: 340
                text: form.localPath
                placeholderText: qsTr("Local folder, e.g. /home/you/Drive")
                onTextChanged: form.localEdited(text)
            }
            Button {
                text: qsTr("Choose…")
                onClicked: form.browseRequested()
            }
        }
        Row {
            spacing: 8
            anchors.horizontalCenter: parent.horizontalCenter
            TextField {
                width: 340
                text: form.remotePath
                placeholderText: qsTr("Remote folder, e.g. /my-files/Synced")
                onTextChanged: form.remoteEdited(text)
            }
            Button {
                text: qsTr("Use whole My Files")
                onClicked: form.remoteEdited("/my-files")
            }
        }
        Label {
            visible: form.errorText.length > 0
            text: form.errorText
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
                enabled: form.localPath.length > 0 && form.remotePath.length > 0 && !root.ui.pair_busy
                onClicked: form.submitted(form.localPath, form.remotePath)
            }
            Button {
                visible: form.showCancel
                text: qsTr("Cancel")
                onClicked: form.cancelled()
            }
        }
    }

    // ---- Setup: choose the local folder + remote folder ----
    Rectangle {
        visible: root.sync.status === "unconfigured"
        anchors.fill: parent
        color: "transparent"

        SyncPairForm {
            anchors.centerIn: parent
            heading: qsTr("Sync a folder with Rusty Drive")
            headingPixelSize: 24
            description: qsTr("Choose a folder on your computer. It becomes a two-way synced folder: add or remove files with Dolphin or any file manager and they sync to the cloud, and changes from your other devices appear in it too.")
            localPath: root.pendingLocalPath
            remotePath: root.pendingRemotePath
            errorText: root.ui.error || ""
            onLocalEdited: (value) => root.pendingLocalPath = value
            onRemoteEdited: (value) => root.pendingRemotePath = value
            onBrowseRequested: localFolderDialog.open()
            onSubmitted: (local, remote) => {
                root.appController.clearError()
                root.appController.setPair(local, remote)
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
            Label {
                visible: !!root.ui.error
                text: root.ui.error || ""
                color: "#b00020"
                wrapMode: Text.WordWrap
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
            }

            // Local folder scanned empty: ask the user before deleting
            // anything in the cloud.
            Row {
                visible: root.sync.status === "paused" && !!root.sync.emptied
                anchors.horizontalCenter: parent.horizontalCenter
                spacing: 8
                Button {
                    text: qsTr("Restore from cloud")
                    onClicked: root.appController.restoreFromCloud()
                }
                Button {
                    text: qsTr("I deleted everything")
                    onClicked: root.appController.confirmLocalDeletion()
                }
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
                            ? qsTr("The installed command-line client (%1) is older than the version this app was tested with (%2). Please update the client.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                            : qsTr("The installed command-line client (%1) is newer than the tested version (%2). It should keep working, but new changes are untested.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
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
                        root.appController.clearError()
                        root.pendingLocalPath = root.sync.local_root || ""
                        root.pendingRemotePath = root.sync.remote_root || "/my-files"
                        root.changePanelVisible = true
                    }
                }
                Button {
                    text: qsTr("Sign out")
                    onClicked: root.appController.signOut()
                }
                Button {
                    text: qsTr("Quit")
                    onClicked: root.appController.requestQuit()
                }
            }
        }
    }

    // ---- Re-picking the pair: setup form over the status view ----
    Rectangle {
        visible: root.changePanelVisible
        anchors.fill: parent
        color: "#eef4ee"

        SyncPairForm {
            anchors.centerIn: parent
            heading: qsTr("Change sync folders")
            showCancel: true
            localPath: root.pendingLocalPath
            remotePath: root.pendingRemotePath
            errorText: root.ui.error || ""
            onLocalEdited: (value) => root.pendingLocalPath = value
            onRemoteEdited: (value) => root.pendingRemotePath = value
            onBrowseRequested: localFolderDialog.open()
            onSubmitted: (local, remote) => {
                root.changePanelVisible = false
                root.appController.clearError()
                root.appController.setPair(local, remote)
            }
            onCancelled: root.changePanelVisible = false
        }
    }

    // FolderDialog returns a file:// URL, not a path. Strip the scheme and
    // decode the percent escapes. Qt encodes every literal "%" as "%25",
    // so decoding normally cannot fail; if it ever does, log the raw URL
    // and keep the undecoded path rather than silently swallowing it.
    function applyFolderSelection(url) {
        let path = String(url).replace(/^file:\/\//, "")
        try {
            path = decodeURIComponent(path)
        } catch (e) {
            console.warn("Cannot decode folder URL, keeping raw path:", url, e)
        }
        root.pendingLocalPath = path
    }

    FolderDialog {
        id: localFolderDialog
        title: qsTr("Choose the folder to sync")
        onAccepted: root.applyFolderSelection(selectedFolder)
    }
}
