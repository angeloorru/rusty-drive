import QtQuick
import QtQuick.Controls

// Sign-in screen: explains the CLI-driven login flow, starts it, and
// shows progress, errors, and CLI version warnings. Every color comes
// from the palette-derived theme, so it reads correctly in light and dark.
Item {
    id: root

    required property var appController
    required property var theme
    property var appState: ({})
    property var ui: root.appState || ({})
    property bool cliOutdated: root.ui.cli_freshness === "outdated"
    property bool cliNewer: root.ui.cli_freshness === "newer" || !!root.ui.cli_untested

    // Text the user can select and copy (same pattern as DriveView).
    component SelectableText: Item {
        id: sel
        width: parent.width
        implicitHeight: label.implicitHeight
        property alias text: label.text
        property alias color: label.color
        property alias font: label.font
        property alias horizontalAlignment: label.horizontalAlignment

        Text {
            id: label
            anchors.fill: parent
            width: parent.width
            wrapMode: Text.WordWrap
            color: theme.muted
            // Hidden while a selection is active: the editor renders the
            // text itself then, so the label's glyphs do not show through
            // the translucent selection highlight and look doubled.
            visible: editor.selectedText.length === 0
        }
        TextEdit {
            id: editor
            anchors.fill: parent
            readOnly: true
            selectByMouse: true
            persistentSelection: true
            textFormat: TextEdit.PlainText
            wrapMode: TextEdit.Wrap
            text: label.text
            font: label.font
            // Transparent while the label renders the text; opaque during
            // a selection so the text stays readable outside the highlight.
            color: editor.selectedText.length === 0 ? "transparent" : label.color
            // Match the label's alignment so the text does not jump when
            // the editor takes over rendering during a selection.
            horizontalAlignment: label.horizontalAlignment
            selectedTextColor: editor.palette.highlightedText
            activeFocusOnPress: false
        }
    }

    // Tinted notice box with an optional action button.
    component Notice: Rectangle {
        id: notice
        width: parent.width
        radius: 8
        property string text: ""
        property color tint
        property string actionText: ""
        signal actionClicked()

        color: Qt.rgba(tint.r, tint.g, tint.b, 0.12)
        border.width: 1
        border.color: Qt.rgba(tint.r, tint.g, tint.b, 0.55)

        Column {
            anchors.fill: parent
            anchors.margins: 12
            spacing: 8
            SelectableText {
                text: notice.text
                color: notice.tint
                width: parent.width
            }
            Button {
                visible: notice.actionText.length > 0
                anchors.horizontalCenter: parent.horizontalCenter
                text: notice.actionText
                onClicked: notice.actionClicked()
            }
        }
    }

    // Numbered step in the "How sign-in works" list.
    component StepRow: Row {
        id: step
        width: parent.width
        spacing: 12
        property int number
        property string title: ""
        property string description: ""

        Rectangle {
            width: 22
            height: 22
            radius: 11
            color: theme.accentBg
            border.width: 1
            border.color: Qt.rgba(theme.accent.r, theme.accent.g, theme.accent.b, 0.55)
            Text {
                anchors.centerIn: parent
                text: step.number
                font.pixelSize: 12
                font.bold: true
                color: theme.accent
            }
        }
        Column {
            width: step.width - 22 - step.spacing
            spacing: 2
            Text {
                text: step.title
                font.pixelSize: 13
                font.bold: true
                color: theme.text
                width: parent.width
                wrapMode: Text.WordWrap
            }
            Text {
                text: step.description
                font.pixelSize: 12
                color: theme.muted
                width: parent.width
                wrapMode: Text.WordWrap
            }
        }
    }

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
                        text: qsTr("Sign in to Rusty Drive")
                        font.pixelSize: 24
                        font.bold: true
                        color: theme.text
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                    }
                    Text {
                        text: qsTr("Sign in with your Proton account to start syncing your folder")
                        font.pixelSize: 13
                        color: theme.muted
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.WordWrap
                    }
                }

                // ---- Login failure ----
                Notice {
                    visible: !!root.ui.error
                    tint: theme.error
                    text: root.ui.error || ""
                    actionText: qsTr("Retry")
                    onActionClicked: root.appController.initialize()
                }

                // ---- CLI freshness warnings ----
                Notice {
                    visible: root.cliOutdated
                    tint: theme.error
                    text: qsTr("The installed command-line client %1 is older than the version this app was tested with (%2). Please update it from the download page before signing in.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                    actionText: qsTr("Open download page")
                    onActionClicked: root.appController.openDownloadPage()
                }
                Notice {
                    visible: !root.cliOutdated && root.cliNewer
                    tint: theme.warn
                    text: qsTr("The installed command-line client %1 is newer than the tested version %2, so some features may not work as expected.").arg(root.ui.cli_version || "").arg(root.ui.cli_tested || "")
                }

                // ---- Primary action ----
                // Never disabled: while a sign-in attempt waits it
                // becomes Cancel, which aborts the attempt and returns
                // the button to Sign in.
                Button {
                    width: parent.width
                    text: root.ui.busy ? qsTr("Cancel") : qsTr("Sign in")
                    highlighted: true
                    onClicked: root.ui.busy
                        ? root.appController.cancelLogin()
                        : root.appController.beginLogin()
                }

                // ---- Waiting for the browser sign-in ----
                Rectangle {
                    visible: root.ui.busy
                    width: parent.width
                    radius: 8
                    color: theme.hoverBg
                    border.width: 1
                    border.color: theme.border

                    Column {
                        anchors.fill: parent
                        anchors.margins: 14
                        spacing: 10
                        Row {
                            width: parent.width
                            spacing: 12
                            BusyIndicator {
                                running: root.ui.busy
                            }
                            Column {
                                width: parent.width - 48 - parent.spacing
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: 2
                                Text {
                                    text: qsTr("Waiting for sign-in…")
                                    font.pixelSize: 13
                                    font.bold: true
                                    color: theme.text
                                    width: parent.width
                                    wrapMode: Text.WordWrap
                                }
                                Text {
                                    text: qsTr("Finish signing in in the browser window that opened. The sign-in stays open for up to 5 minutes. Closed the browser? Click Cancel, then sign in again.")
                                    font.pixelSize: 12
                                    color: theme.muted
                                    width: parent.width
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }
                        // Cancel lives on the primary button while busy.
                        Button {
                            visible: !!root.ui.login_url
                            text: qsTr("Open sign-in page")
                            onClicked: root.appController.openLoginUrl()
                        }
                    }
                }

                // ---- Divider ----
                Rectangle {
                    width: parent.width
                    height: 1
                    color: theme.border
                }

                // ---- How sign-in works ----
                Column {
                    width: parent.width
                    spacing: 10
                    Text {
                        text: qsTr("How sign-in works")
                        font.pixelSize: 13
                        font.bold: true
                        color: theme.text
                    }
                    StepRow {
                        number: 1
                        title: qsTr("You start the flow")
                        description: qsTr("Clicking Sign in runs the official command-line client, which handles the whole sign-in flow.")
                    }
                    StepRow {
                        number: 2
                        title: qsTr("Sign in in your browser")
                        description: qsTr("Your browser opens the Proton sign-in page. Your password never enters this app.")
                    }
                    StepRow {
                        number: 3
                        title: qsTr("Stored in your keyring")
                        description: qsTr("The client stores the session securely in your system keyring, and this app uses it to sync your files.")
                    }
                }

                // ---- CLI version footer ----
                SelectableText {
                    visible: !!root.ui.cli_version
                    width: parent.width
                    horizontalAlignment: Text.AlignHCenter
                    font.pixelSize: 12
                    color: theme.muted
                    text: qsTr("Command-line client %1").arg(root.ui.cli_version || "")
                }
            }
        }
    }
}