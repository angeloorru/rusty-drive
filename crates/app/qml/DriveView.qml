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
    // Problem states show the warning glyph instead of a green check. A
    // user-initiated pause is a deliberate state, not a problem: it gets
    // the neutral pause glyph instead of the warning triangle.
    property bool isUserPaused: root.sync.status === "paused" && !!root.sync.user_paused
    property bool isProblem: !root.isUserPaused && (root.sync.status === "error" || root.sync.status === "offline" || root.sync.status === "warning" || root.sync.status === "paused")
    // One-word heading for the status card: problem states name the
    // problem, the rest follow the pass state.
    property string statusWord: {
        if (root.isUserPaused)
            return qsTr("Sync paused")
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
    // The path line is split so the folder path can render in the
    // regular text color: a muted prefix ("Synchronized into:", or the
    // problem state for problem states) followed by the path itself.
    property string pathPrefix: {
        if (root.isProblem || root.isUserPaused)
            return root.statusWord + ":"
        return root.sync.settled ? qsTr("Synchronized into:") : qsTr("Syncing into:")
    }
    property string pathValue: root.sync.local_root || "?"
    // Round spinner while a pass is in flight (or its settle confirm is
    // pending); green check once the state is verified settled.
    property bool showSpinner: !root.isProblem && !root.sync.settled
        && (root.sync.status === "running" || root.sync.status === "syncing")
    property bool showCheck: !root.isProblem && root.sync.settled === true

    // The avatar was clicked: Main.qml opens the window-level profile
    // popup. Popups cannot live inside this view (a Qt 6.10 regression
    // hangs open() for popups created inside Loader-loaded items), so
    // the popup is owned by the window and this view only signals.
    signal accountRequested()
    // The selective sync radio was clicked: Main.qml opens the
    // window-level exclusion picker (same popup-in-Loader reason).
    signal selectiveSyncRequested()
    // Exposed for Main.qml to position the popup against: ids are not
    // reachable from outside the component.
    property alias avatarCircle: avatar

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
        // Radio semantics plus keyboard selection for the option rows.
        activeFocusOnTab: option.selectable
        Accessible.role: Accessible.RadioButton
        Accessible.name: option.title
        Accessible.checked: option.selected
        Keys.onSpacePressed: {
            option.clicked()
            event.accepted = true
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

    // The selective sync summary that replaces the radio once exclusions
    // exist: a check, the excluded count, and an explicit Manage button.
    component SelectiveSyncManageRow: Rectangle {
        id: selectiveManage
        required property int excludedCount
        required property string remotePath
        signal clicked()

        height: manageRow.implicitHeight + 24
        radius: 8
        color: selectiveManage.hovered ? theme.hoverBg : theme.accentBg
        border.width: 1
        border.color: theme.accent
        property bool hovered: manageMouse.containsMouse
        activeFocusOnTab: true
        Accessible.role: Accessible.Button
        Accessible.name: qsTr("Manage selective sync")
        Keys.onSpacePressed: {
            selectiveManage.clicked()
            event.accepted = true
        }
        Keys.onEnterPressed: {
            selectiveManage.clicked()
            event.accepted = true
        }
        Keys.onReturnPressed: {
            selectiveManage.clicked()
            event.accepted = true
        }
        MouseArea {
            id: manageMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: selectiveManage.clicked()
        }
        Row {
            id: manageRow
            x: 12
            width: parent.width - 24
            anchors.verticalCenter: parent.verticalCenter
            spacing: 12
            Rectangle {
                width: 18
                height: 18
                radius: 9
                anchors.verticalCenter: parent.verticalCenter
                color: theme.accent
                Text {
                    anchors.centerIn: parent
                    text: "✓"
                    font.pixelSize: 11
                    font.bold: true
                    color: (0.299 * theme.accent.r
                            + 0.587 * theme.accent.g
                            + 0.114 * theme.accent.b) > 0.6
                        ? "#000000" : "#ffffff"
                }
            }
            Column {
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width - 18 - 2 * parent.spacing
                       - manageButton.width
                spacing: 2
                SelectableText {
                    theme: root.theme
                    text: qsTr("Selective sync")
                    font.bold: true
                    color: theme.text
                    width: parent.width
                }
                SelectableText {
                    theme: root.theme
                    text: {
                        const base = qsTr("%1 folder(s) or file(s) excluded")
                            .arg(selectiveManage.excludedCount)
                        return selectiveManage.remotePath !== "/my-files"
                            ? base + " · " + selectiveManage.remotePath
                            : base
                    }
                    color: theme.muted
                    font.pixelSize: 12
                    width: parent.width
                }
            }
            ThemeButton {
                id: manageButton
                text: qsTr("Manage")
                anchors.verticalCenter: parent.verticalCenter
                onClicked: selectiveManage.clicked()
            }
        }
    }

    // Shared form for the setup and "Change…" panels. The remote side
    // offers the whole My Files drive (the cloud root) plus the selective
    // sync picker; the whole-drive option is selected whenever the value
    // is the root.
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
        // Selective sync applies to a configured pair: the setup form
        // (no pair yet) hides the card instead of failing on save.
        property bool pairConfigured: true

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
                        Accessible.name: qsTr("Local folder")
                        onTextChanged: form.localEdited(text)
                    }
                    ThemeButton {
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
                        // The picker trigger while nothing is excluded
                        // yet: a radio fits the "what should sync" choice.
                        visible: form.pairConfigured
                                 && !((root.sync.excluded || []).length > 0)
                        title: qsTr("Selective sync")
                        subtitle: form.remotePath !== "/my-files"
                            ? form.remotePath // legacy pair: show its value
                            : qsTr("Choose folders and files to exclude")
                        onClicked: root.selectiveSyncRequested()
                    }
                    // Once exclusions exist the choice is made: the radio
                    // (a state indicator, not a way back into the picker)
                    // is replaced by a plain manage row with an explicit
                    // button.
                    SelectiveSyncManageRow {
                        visible: form.pairConfigured
                                 && (root.sync.excluded || []).length > 0
                        width: parent.width
                        excludedCount: (root.sync.excluded || []).length
                        remotePath: form.remotePath
                        onClicked: root.selectiveSyncRequested()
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
            ThemeButton {
                width: parent.width
                primary: true
                text: qsTr("Start syncing")
                enabled: form.localPath.length > 0 && form.remotePath.length > 0
                         && !root.ui.pair_busy
                onClicked: form.submitted(form.localPath, form.remotePath)
            }
            ThemeButton {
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
                pairConfigured: false // selective sync comes after first sync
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

                    // The state block reads as one unit: tight spacing
                    // inside, then the column's larger spacing separates
                    // it from the actions below.
                    Column {
                        width: parent.width
                        spacing: 8

                        Text {
                            text: root.statusWord
                            font.pixelSize: 24
                            font.bold: true
                            font.letterSpacing: 0.5
                            color: theme.text
                            width: parent.width
                            horizontalAlignment: Text.AlignHCenter
                        }
                        // State glyph under the heading: round spinner
                        // while a pass runs, check once settled, warning
                        // glyph for problem states. The glyphs sit in a
                        // soft tinted circle so they read as a badge.
                        BusyIndicator {
                            visible: root.showSpinner
                            running: root.showSpinner
                            width: 48
                            height: 48
                            anchors.horizontalCenter: parent.horizontalCenter
                        }
                        Rectangle {
                            visible: root.showCheck || root.isProblem || root.isUserPaused
                            width: 44
                            height: 44
                            radius: 22
                            anchors.horizontalCenter: parent.horizontalCenter
                            color: Qt.rgba(
                                root.isProblem ? theme.error.r
                                    : root.isUserPaused ? theme.muted.r : theme.ok.r,
                                root.isProblem ? theme.error.g
                                    : root.isUserPaused ? theme.muted.g : theme.ok.g,
                                root.isProblem ? theme.error.b
                                    : root.isUserPaused ? theme.muted.b : theme.ok.b, 0.15)
                            Text {
                                anchors.centerIn: parent
                                text: root.isProblem ? "⚠" : root.isUserPaused ? "⏸" : "✓"
                                font.pixelSize: 24
                                color: root.isProblem ? theme.error
                                    : root.isUserPaused ? theme.muted : theme.ok
                            }
                        }
                        // Muted prefix + the folder path in the regular
                        // text color, so the important part stands out.
                        Row {
                            id: pathRow
                            anchors.horizontalCenter: parent.horizontalCenter
                            spacing: 8
                            SelectableText {
                                id: pathPrefixText
                                theme: root.theme
                                width: implicitWidth
                                text: root.pathPrefix
                                font.pixelSize: 12
                                font.letterSpacing: 0.4
                                color: theme.muted
                            }
                            SelectableText {
                                theme: root.theme
                                width: Math.min(implicitWidth,
                                                pathRow.parent.width - pathRow.spacing
                                                - pathPrefixText.width)
                                text: root.pathValue
                                font.pixelSize: 13
                                font.weight: Font.Medium
                                color: theme.text
                            }
                        }
                        // Error as a soft red pill, matching the CLI
                        // freshness notice.
                        Rectangle {
                            visible: !!root.ui.error
                            width: parent.width
                            radius: 6
                            color: theme.errorBg
                            border.color: Qt.rgba(theme.error.r, theme.error.g,
                                                  theme.error.b, 0.55)
                            implicitHeight: errorText.implicitHeight + 16
                            SelectableText {
                                id: errorText
                                theme: root.theme
                                text: root.ui.error || ""
                                color: theme.error
                                width: parent.width - 16
                                horizontalAlignment: Text.AlignHCenter
                                anchors.centerIn: parent
                            }
                        }
                    }

                    // Local folder scanned empty: ask the user before deleting
                    // anything in the cloud. Hidden while the user has paused
                    // sync (the loop ignores these hints until resumed).
                    Row {
                        visible: root.sync.status === "paused" && !!root.sync.emptied
                                 && !root.sync.user_paused
                        width: parent.width
                        spacing: 8
                        ThemeButton {
                            primary: true
                            width: (parent.width - parent.spacing) / 2
                            text: qsTr("Restore from cloud")
                            onClicked: root.appController.restoreFromCloud()
                        }
                        ThemeButton {
                            width: (parent.width - parent.spacing) / 2
                            text: qsTr("I deleted everything")
                            onClicked: root.appController.confirmLocalDeletion()
                        }
                    }

                    // User-initiated pause: a single resume action, mirroring
                    // the tray menu's "Resume sync".
                    Row {
                        visible: root.isUserPaused
                        width: parent.width
                        spacing: 8
                        ThemeButton {
                            primary: true
                            width: parent.width
                            text: qsTr("Resume sync")
                            onClicked: root.appController.resumeSync()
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
                            ThemeButton {
                                visible: root.ui.cli_freshness === "outdated"
                                anchors.horizontalCenter: parent.horizontalCenter
                                text: qsTr("Open download page")
                                onClicked: root.appController.openDownloadPage()
                            }
                        }
                    }
                    // Action rows: each row spans the card and its buttons
                    // share it equally, so all four actions read as one
                    // uniform block. Sync now is the one primary.
                    Row {
                        width: parent.width
                        spacing: 8
                        ThemeButton {
                            primary: true
                            width: (parent.width - parent.spacing) / 2
                            text: qsTr("Sync now")
                            // While paused the loop ignores sync hints; the
                            // resume button above is the way back.
                            enabled: !root.sync.user_paused
                            onClicked: root.appController.syncNow()
                        }
                        ThemeButton {
                            width: (parent.width - parent.spacing) / 2
                            text: qsTr("Open folder")
                            onClicked: root.appController.openLocalFolder()
                        }
                    }
                    Row {
                        width: parent.width
                        spacing: 8
                        ThemeButton {
                            width: (parent.width - parent.spacing) / 2
                            text: qsTr("Change sync folder")
                            onClicked: {
                                root.appController.clearError()
                                root.pendingLocalPath = root.sync.local_root || ""
                                root.pendingRemotePath = root.sync.remote_root || "/my-files"
                                root.changePanelVisible = true
                            }
                        }
                        ThemeButton {
                            width: (parent.width - parent.spacing) / 2
                            text: qsTr("Quit")
                            onClicked: root.appController.requestQuit()
                        }
                    }

                    // Card footer: closing the window keeps the app alive
                    // in the system tray, where the same actions are
                    // available.
                    Rectangle {
                        width: parent.width
                        height: 1
                        color: theme.border
                    }
                    SelectableText {
                        theme: root.theme
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        color: theme.muted
                        font.pixelSize: 12
                        text: qsTr("You can close this window. Rusty Drive keeps running in the system tray.")
                    }
                }

            }
        }

        // Profile circle in the window's top right corner: the account
        // details, start-at-login setting, profile image picker, and
        // sign-out live behind it.
        Rectangle {
            id: avatar
            width: 44
            height: 44
            radius: 22
            anchors.top: parent.top
            anchors.right: parent.right
            anchors.topMargin: 20
            anchors.rightMargin: 20
            color: theme.accentBg
            border.width: avatar.activeFocus ? 2 : 1
            border.color: avatar.activeFocus
                ? theme.accent
                : theme.controlBorder
            clip: true
            // Keyboard and screen readers can reach the account popup
            // like any other button.
            activeFocusOnTab: true
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("Account")
            Keys.onSpacePressed: {
                root.accountRequested()
                event.accepted = true
            }
            Keys.onEnterPressed: {
                root.accountRequested()
                event.accepted = true
            }
            Keys.onReturnPressed: {
                root.accountRequested()
                event.accepted = true
            }

            // Silhouette placeholder: head circle + shoulders, sized to
            // stay fully inside the circle.
            property bool everLoaded: false
            Rectangle {
                visible: !avatarCanvas.visible
                width: 12
                height: 12
                radius: 6
                anchors.horizontalCenter: parent.horizontalCenter
                y: 9
                color: theme.accent
            }
            Rectangle {
                visible: !avatarCanvas.visible
                width: 24
                height: 12
                radius: 6
                anchors.horizontalCenter: parent.horizontalCenter
                y: 24
                color: theme.accent
            }
            // The picked image, painted into a circle on a canvas. A
            // Canvas is used because the parent's clip let square
            // corners through on some backends and Qt 6 requires
            // precompiled shaders for ShaderEffect, while the canvas
            // draws the circular crop itself everywhere. The state
            // carries a ready file URL with the install generation in
            // the query, so a re-pick reloads the same path.
            Image {
                id: avatarImage
                visible: false
                source: root.ui.profile_image_url || ""
            }
            Canvas {
                id: avatarCanvas
                width: parent.width - 4
                height: parent.height - 4
                anchors.centerIn: parent
                // Stays visible through reloads (a re-pick keeps the old
                // frame while the new one loads) but hides when the
                // image is removed or broken, so the placeholder returns.
                visible: avatar.everLoaded
                    && (avatarImage.status === Image.Ready
                        || avatarImage.status === Image.Loading)
                onPaint: {
                    const ctx = getContext("2d")
                    ctx.reset()
                    // Circular clip, then the image scaled to cover the
                    // canvas (PreserveAspectCrop) inside it.
                    ctx.beginPath()
                    ctx.arc(width / 2, height / 2, width / 2, 0, Math.PI * 2)
                    ctx.clip()
                    const iw = avatarImage.paintedWidth
                    const ih = avatarImage.paintedHeight
                    if (iw > 0 && ih > 0) {
                        const scale = Math.max(width / iw, height / ih)
                        const dw = iw * scale
                        const dh = ih * scale
                        ctx.drawImage(avatarImage, (width - dw) / 2, (height - dh) / 2, dw, dh)
                    }
                }
            }
            Connections {
                target: avatarImage
                function onStatusChanged() {
                    if (avatarImage.status === Image.Ready) {
                        avatar.everLoaded = true
                        avatarCanvas.requestPaint()
                    } else if (avatarImage.status === Image.Null
                            || avatarImage.status === Image.Error) {
                        // Source removed or undecodable: drop the old
                        // frame so the placeholder comes back.
                        avatar.everLoaded = false
                    }
                }
            }

            MouseArea {
                id: avatarMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.accountRequested()
            }
            ToolTip.text: qsTr("Account")
            ToolTip.visible: avatarMouse.containsMouse
            ToolTip.delay: 500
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
