import QtQuick
import QtQuick.Controls

// The window shows exactly one of two panels:
//  - setup (no pair configured): choose the local + remote folder
//  - status (configured): sync state, folder pair, last result, actions
// The OS folder + tray indicator are the interface; this window is only
// for setup and status.
Item {
    id: root

    required property var appController
    required property var theme
    property var appState: ({})
    property var ui: root.appState || ({})
    property var sync: root.ui.sync || ({})
    property string pendingLocalPath: ""
    property string pendingRemotePath: "/my-files"
    property bool changePanelVisible: false
    // Problem states show the warning glyph instead of a green check.
    property bool isProblem: root.sync.status === "error" || root.sync.status === "offline" || root.sync.status === "warning" || root.sync.status === "paused"
    // One-word heading for the status card: problem states name the
    // problem, the rest follow the pass state.
    property string statusWord: {
        if (root.isProblem) {
            switch (root.sync.status) {
            case "offline": return qsTr("Offline")
            case "paused": return qsTr("Sync paused")
            case "error": return qsTr("Sync error")
            default: return qsTr("Attention needed") // warning
            }
        }
        return root.sync.settled ? qsTr("Synchronized") : qsTr("Syncing")
    }
    // "Syncing into: /home/..." path line; problem states show
    // "<state>: <path>" instead.
    property string pathLine: {
        const local = root.sync.local_root || "?"
        if (root.isProblem)
            return qsTr("%1: %2").arg(root.statusWord).arg(local)
        return root.sync.settled
            ? qsTr("Synchronized into: %1").arg(local)
            : qsTr("Syncing into: %1").arg(local)
    }
    // Round spinner while a pass is in flight (or its settle confirm is
    // pending); green check once the state is verified settled.
    property bool showSpinner: !root.isProblem && !root.sync.settled
        && (root.sync.status === "running" || root.sync.status === "syncing")
    property bool showCheck: !root.isProblem && root.sync.settled

    // The OS folder picker (freedesktop portal) returns through the
    // controller; copy the picked folder into the form.
    Connections {
        target: root.appController
        function onPickedFolderChanged() {
            root.pendingLocalPath = root.appController.pickedFolder
        }
    }

    // A selectable card-style option row (radio look): title + subtitle
    // with a checked indicator. Plain items only, so the exact metrics are
    // ours: no control style can override the layout (native styles
    // reposition button content themselves).
    component RemoteOption: Rectangle {
        id: option
        width: parent.width
        height: optionRow.implicitHeight + 20
        radius: 8
        property bool selected: false
        property bool selectable: true
        property string title: ""
        property string subtitle: ""
        signal clicked()

        color: option.selected ? theme.accentBg
             : option.hovered ? theme.hoverBg
             : "transparent"
        border.width: 1
        border.color: option.selected ? theme.accent : theme.border

        property bool hovered: optionMouse.containsMouse

        MouseArea {
            id: optionMouse
            anchors.fill: parent
            enabled: option.selectable
            hoverEnabled: true
            cursorShape: option.selectable ? Qt.PointingHandCursor : Qt.ArrowCursor
            onClicked: option.clicked()
        }

        Row {
            id: optionRow
            // Exact gap between the card's left edge and the radio dot.
            x: 12
            anchors.verticalCenter: parent.verticalCenter
            spacing: 12
            opacity: option.selectable ? 1 : 0.6
            Rectangle {
                width: 18
                height: 18
                radius: 9
                anchors.verticalCenter: parent.verticalCenter
                color: "transparent"
                border.width: 2
                border.color: option.selected ? theme.accent : theme.muted
                Rectangle {
                    visible: option.selected
                    anchors.centerIn: parent
                    width: 8
                    height: 8
                    radius: 4
                    color: theme.accent
                }
            }
            Column {
                anchors.verticalCenter: parent.verticalCenter
                width: option.width - 12 - 18 - 2 * parent.spacing
                spacing: 2
                SelectableText {
                    theme: root.theme
                    text: option.title
                    font.bold: true
                    color: option.selectable ? theme.text : theme.muted
                    width: parent.width
                }
                SelectableText {
                    theme: root.theme
                    visible: option.subtitle.length > 0
                    text: option.subtitle
                    color: theme.muted
                    font.pixelSize: 12
                    width: parent.width
                }
            }
        }
    }

    // Shared form for the setup and "Change…" panels. The remote side is a
    // choice between the whole My Files drive (the cloud root) and one
    // folder inside it; the whole-drive option is selected whenever the
    // value is the root.
    component SyncPairForm: Rectangle {
        id: form
        width: 540
        radius: 12
        color: theme.card
        border.color: theme.border
        border.width: 1

        property string heading
        property string description: ""
        property bool showCancel: false
        property string localPath: ""
        property string remotePath: "/my-files"
        property string errorText: ""
        property int headingPixelSize: 24

        signal localEdited(string value)
        signal remoteEdited(string value)
        signal browseRequested()
        signal submitted(string local, string remote)
        signal cancelled()

        Column {
            anchors.fill: parent
            anchors.margins: 24
            spacing: 16

            Column {
                width: parent.width
                spacing: 8
                Text {
                    text: form.heading
                    font.pixelSize: form.headingPixelSize
                    font.bold: true
                    color: theme.text
                    width: parent.width
                    wrapMode: Text.WordWrap
                }
                SelectableText {
                    theme: root.theme
                    visible: form.description.length > 0
                    width: parent.width
                    color: theme.muted
                    font.pixelSize: 13
                    text: form.description
                }
            }

            // ---- Local folder ----
            Column {
                width: parent.width
                spacing: 6
                Label {
                    text: qsTr("Local folder")
                    font.bold: true
                    color: theme.text
                }
                SelectableText {
                    theme: root.theme
                    width: parent.width
                    color: theme.muted
                    font.pixelSize: 12
                    text: qsTr("Files you add or change here sync with the cloud")
                }
                Row {
                    width: parent.width
                    spacing: 8
                    TextField {
                        id: localField
                        width: parent.width - chooseFolderButton.width - parent.spacing
                        // Match the button beside it so the row is flush.
                        height: chooseFolderButton.height
                        text: form.localPath
                        placeholderText: qsTr("/home/you/Drive")
                        onTextChanged: form.localEdited(text)
                    }
                    Button {
                        id: chooseFolderButton
                        text: qsTr("Choose folder")
                        enabled: !root.appController.pickerOpen
                        onClicked: form.browseRequested()
                    }
                }
            }

            // ---- What should sync ----
            Column {
                width: parent.width
                spacing: 6
                Label {
                    text: qsTr("What should sync?")
                    font.bold: true
                    color: theme.text
                }
                SelectableText {
                    theme: root.theme
                    width: parent.width
                    color: theme.muted
                    font.pixelSize: 12
                    text: qsTr("Everything in your cloud drive stays mirrored")
                }
                // The option cards span the full form width; the gap is
                // inside each card (see RemoteOption's leftPadding).
                Column {
                    width: parent.width
                    spacing: 8
                    // A touch more air above the first card.
                    Item {
                        width: 1
                        height: 6
                    }
                    RemoteOption {
                        width: parent.width
                        selected: form.remotePath === "/my-files"
                        title: qsTr("My entire drive (My Files)")
                        subtitle: qsTr("Syncs everything in your cloud drive")
                        onClicked: form.remoteEdited("/my-files")
                    }
                    RemoteOption {
                        width: parent.width
                        selectable: false // selective sync is not available yet
                        selected: form.remotePath !== "/my-files"
                        title: qsTr("A folder inside My Files")
                        subtitle: form.remotePath !== "/my-files"
                            ? form.remotePath // legacy pair: show its value
                            : qsTr("Selective sync is coming soon")
                    }
                }
            }

            // ---- Error + actions ----
            SelectableText {
                theme: root.theme
                visible: form.errorText.length > 0
                text: form.errorText
                color: theme.error
                width: parent.width
            }
            Button {
                width: parent.width
                text: qsTr("Start syncing")
                highlighted: true
                enabled: form.localPath.length > 0 && form.remotePath.length > 0
                         && !root.ui.pair_busy
                onClicked: form.submitted(form.localPath, form.remotePath)
            }
            Button {
                visible: form.showCancel
                width: parent.width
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

        Flickable {
            anchors.fill: parent
            contentWidth: Math.max(width, 560)
            contentHeight: setupForm.y + setupForm.height + 40
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            SyncPairForm {
                id: setupForm
                anchors.top: parent.top
                anchors.topMargin: 40
                anchors.horizontalCenter: parent.horizontalCenter
                heading: qsTr("Sync a folder with Rusty Drive")
                headingPixelSize: 24
                description: qsTr("Choose a folder on your computer. It becomes a two-way synced folder: add or remove files with Dolphin or any file manager and they sync to the cloud, and changes from your other devices appear in it too.")
                localPath: root.pendingLocalPath
                remotePath: root.pendingRemotePath
                errorText: root.ui.error || root.appController.pickerError || ""
                onLocalEdited: (value) => root.pendingLocalPath = value
                onRemoteEdited: (value) => root.pendingRemotePath = value
                onBrowseRequested: root.appController.browseLocalFolder()
                onSubmitted: (local, remote) => {
                    root.appController.clearError()
                    root.appController.setPair(local, remote)
                }
            }
        }
    }

    // ---- Configured: status view ----
    Rectangle {
        visible: root.sync.status !== "unconfigured" && !root.changePanelVisible
        anchors.fill: parent
        color: "transparent"

        // Same Flickable + card pattern as the sign-in and CLI views.
        Flickable {
            anchors.fill: parent
            contentWidth: Math.max(width, 600)
            contentHeight: statusCard.y + statusCard.height + 40
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Rectangle {
                id: statusCard
                anchors.top: parent.top
                anchors.topMargin: 36
                anchors.horizontalCenter: parent.horizontalCenter
                width: 560
                // Anchors do not size the parent, so without this the
                // card would collapse to zero height and its background
                // and border would never render.
                height: statusColumn.implicitHeight + 64
                radius: 12
                color: theme.card
                border.color: theme.border
                border.width: 1

                Column {
                    id: statusColumn
                    anchors.fill: parent
                    anchors.margins: 32
                    spacing: 16

                    Text {
                        text: root.statusWord
                        font.pixelSize: 24
                        font.bold: true
                        color: theme.text
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                    }
                    // State glyph under the heading: round spinner while
                    // a pass runs, check once settled, warning glyph for
                    // problem states.
                    BusyIndicator {
                        visible: root.showSpinner
                        running: root.showSpinner
                        width: 48
                        height: 48
                        anchors.horizontalCenter: parent.horizontalCenter
                    }
                    Text {
                        visible: root.showCheck || root.isProblem
                        text: root.isProblem ? "⚠" : "✓"
                        font.pixelSize: 48
                        anchors.horizontalCenter: parent.horizontalCenter
                        color: root.isProblem ? theme.error : theme.ok
                    }
                    SelectableText {
                        theme: root.theme
                        text: root.pathLine
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        color: theme.muted
                    }
                    SelectableText {
                        theme: root.theme
                        visible: !!root.ui.error
                        text: root.ui.error || ""
                        color: theme.error
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                    }

                    // Account dashboard: who is signed in, the plan, and
                    // the cloud storage usage. Hidden when no data is
                    // available (no keyring session, or the fetch never
                    // succeeded).
                    Rectangle {
                        id: accountPanel
                        visible: !!root.ui.account
                        width: parent.width
                        // Rectangles contribute nothing to the parent
                        // Column's implicit height, so size it from the
                        // content like the status card does.
                        height: accountColumn.implicitHeight + 28
                        radius: 8
                        color: theme.hoverBg
                        border.color: theme.border
                        border.width: 1

                        property var account: root.ui.account || {}
                        property real usedFraction: {
                            const max = account.max_space || 0
                            if (max <= 0)
                                return 0
                            return Math.min(1, Math.max(0, account.used_space / max))
                        }
                        function gib(bytes) {
                            return (bytes / 1073741824).toFixed(1) + " GiB"
                        }

                        Column {
                            id: accountColumn
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: 14
                            anchors.rightMargin: 14
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 6

                            SelectableText {
                                theme: root.theme
                                width: parent.width
                                font.bold: true
                                color: theme.text
                                text: accountPanel.account.display_name
                                    ? qsTr("%1 · %2").arg(accountPanel.account.display_name).arg(accountPanel.account.email)
                                    : accountPanel.account.email || ""
                            }
                            SelectableText {
                                theme: root.theme
                                width: parent.width
                                color: theme.muted
                                font.pixelSize: 12
                                text: accountPanel.account.plan || ""
                            }
                            SelectableText {
                                theme: root.theme
                                width: parent.width
                                color: theme.muted
                                font.pixelSize: 12
                                text: qsTr("%1 of %2 used").arg(accountPanel.gib(accountPanel.account.used_space || 0)).arg(accountPanel.gib(accountPanel.account.max_space || 0))
                            }
                            // Storage usage bar.
                            Rectangle {
                                id: storageBar
                                width: parent.width
                                height: 8
                                radius: 4
                                color: theme.border
                                Rectangle {
                                    height: parent.height
                                    width: storageBar.width * accountPanel.usedFraction
                                    radius: 4
                                    color: theme.accent
                                }
                            }
                            SelectableText {
                                theme: root.theme
                                visible: !!accountPanel.account.stale
                                width: parent.width
                                color: theme.warn
                                font.pixelSize: 12
                                text: qsTr("Last known values, updated %1").arg(Qt.formatDateTime(new Date((accountPanel.account.updated_at || 0) * 1000), "hh:mm"))
                            }
                        }
                    }

                    // Local folder scanned empty: ask the user before deleting
                    // anything in the cloud.
                    Row {
                        visible: root.sync.status === "paused" && !!root.sync.emptied
                        anchors.horizontalCenter: parent.horizontalCenter
                        spacing: 8
                        Button {
                            text: qsTr("Restore from cloud")
                            highlighted: true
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
                        color: root.ui.cli_freshness === "outdated" ? theme.errorBg : theme.warnBg
                        border.color: root.ui.cli_freshness === "outdated" ? theme.error : theme.warn
                        Column {
                            anchors.margins: 10
                            anchors.fill: parent
                            spacing: 6
                            SelectableText {
                                theme: root.theme
                                width: parent.width
                                horizontalAlignment: Text.AlignHCenter
                                color: root.ui.cli_freshness === "outdated" ? theme.error : theme.warn
                                text: root.ui.cli_freshness === "outdated"
                                    ? qsTr("The installed CLI client (%1) is older than the version this app was tested with (%2). Please update the client.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                                    : qsTr("The installed CLI client (%1) is newer than the tested version (%2). It should keep working, but new changes are untested.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                            }
                            Button {
                                visible: root.ui.cli_freshness === "outdated"
                                anchors.horizontalCenter: parent.horizontalCenter
                                text: qsTr("Open download page")
                                onClicked: root.appController.openDownloadPage()
                            }
                        }
                    }
                    // Compact action rows: Sync now is the one primary,
                    // everything else stays a standard secondary button.
                    Row {
                        anchors.horizontalCenter: parent.horizontalCenter
                        spacing: 8
                        Button {
                            text: qsTr("Sync now")
                            highlighted: true
                            onClicked: root.appController.syncNow()
                        }
                        Button {
                            text: qsTr("Open folder")
                            onClicked: root.appController.openLocalFolder()
                        }
                    }
                    Row {
                        anchors.horizontalCenter: parent.horizontalCenter
                        spacing: 8
                        Button {
                            text: qsTr("Change sync folder")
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

                    // Footer: the start-at-login setting, small and muted.
                    Rectangle {
                        width: parent.width
                        height: 1
                        color: theme.border
                    }
                    CheckBox {
                        text: qsTr("Start at login")
                        checked: !!root.sync.autostart
                        font.pixelSize: 12
                        // Clicking to check the box focuses the control,
                        // and the Plasma style then draws its focus ring
                        // around the label, which reads as an underline.
                        // This is a pointer-only footer setting, so drop
                        // focus (and with it the ring).
                        focusPolicy: Qt.NoFocus
                        // Only the label is muted; the indicator keeps
                        // the regular palette colors (Fusion reads the
                        // label from palette.windowText).
                        palette.windowText: theme.muted
                        onToggled: root.appController.setAutostart(checked)
                    }
                }
            }
        }
    }

    // ---- Re-picking the pair: setup form over the status view ----
    Rectangle {
        visible: root.changePanelVisible
        anchors.fill: parent
        color: theme.panel

        Flickable {
            anchors.fill: parent
            contentWidth: Math.max(width, 560)
            contentHeight: changeForm.y + changeForm.height + 40
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            SyncPairForm {
                id: changeForm
                anchors.top: parent.top
                anchors.topMargin: 40
                anchors.horizontalCenter: parent.horizontalCenter
                heading: qsTr("Change sync folders")
                showCancel: true
                localPath: root.pendingLocalPath
                remotePath: root.pendingRemotePath
                errorText: root.ui.error || root.appController.pickerError || ""
                onLocalEdited: (value) => root.pendingLocalPath = value
                onRemoteEdited: (value) => root.pendingRemotePath = value
                onBrowseRequested: root.appController.browseLocalFolder()
                onSubmitted: (local, remote) => {
                    root.changePanelVisible = false
                    root.appController.clearError()
                    root.appController.setPair(local, remote)
                }
                onCancelled: root.changePanelVisible = false
            }
        }
    }
}
