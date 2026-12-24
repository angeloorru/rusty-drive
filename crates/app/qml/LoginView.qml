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

    // One-line CLI client status for the footer row: what the check is
    // doing, then what it found. Outdated wins over untested, mirroring
    // the old notice priority, and the Update button pairs with it.
    property string cliStatusText: {
        if (root.ui.cli_checking) return qsTr("Checking version…")
        // Strip the semver build metadata: the footer only needs "0.9.0".
        const v = (root.ui.cli_version || "").split("+")[0]
        if (root.ui.cli_freshness === "current") return qsTr("Up to date (%1)").arg(v)
        if (root.ui.cli_freshness === "outdated") return qsTr("Update available (%1)").arg(v)
        if (root.ui.cli_freshness === "newer") return qsTr("%1 (newer than tested)").arg(v)
        if (root.ui.cli_untested) return qsTr("%1 (untested)").arg(v)
        return v ? qsTr("Version %1").arg(v) : qsTr("Not detected")
    }
    property color cliStatusColor: {
        if (root.ui.cli_checking) return theme.muted
        if (root.ui.cli_freshness === "current") return theme.ok
        if (root.ui.cli_freshness === "outdated" || root.ui.cli_freshness === "newer"
                || root.ui.cli_untested) return theme.warn
        return theme.muted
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
                    theme: root.theme
                    visible: !!root.ui.error
                    tint: theme.error
                    text: root.ui.error || ""
                    actionText: qsTr("Retry")
                    onActionClicked: root.appController.initialize()
                }

                // ---- Primary action ----
                // Never disabled: while a sign-in attempt waits it
                // becomes Cancel, which aborts the attempt and returns
                // the button to Sign in.
                ThemeButton {
                    width: parent.width
                    primary: true
                    text: root.ui.busy ? qsTr("Cancel") : qsTr("Sign in")
                    onClicked: root.ui.busy
                        ? root.appController.cancelLogin()
                        : root.appController.beginLogin()
                }

                // ---- Waiting for the browser sign-in ----
                Rectangle {
                    visible: !!root.ui.busy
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
                                running: !!root.ui.busy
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
                        ThemeButton {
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
                        theme: root.theme
                        number: 1
                        title: qsTr("You start the flow")
                        description: qsTr("Clicking Sign in runs the official CLI client, which handles the whole sign-in flow.")
                    }
                    StepRow {
                        theme: root.theme
                        number: 2
                        title: qsTr("Sign in in your browser")
                        description: qsTr("Your browser opens the Proton sign-in page. Your password never enters this app.")
                    }
                    StepRow {
                        theme: root.theme
                        number: 3
                        title: qsTr("Stored in your keyring")
                        description: qsTr("The client stores the session securely in your system keyring, and this app uses it to sync your files.")
                    }
                }

                // ---- CLI client status ----
                // Compact footer row: a small spinner while the version
                // check runs, then either "Up to date" or an Update button
                // to the download page (and a re-check arrow). Every color
                // comes from the theme, so it reads correctly in light and
                // dark. The spinner and arrow keep fixed slots, so the
                // texts never shift when a check starts or ends.
                Row {
                    anchors.horizontalCenter: parent.horizontalCenter
                    spacing: 8

                    BusyIndicator {
                        visible: !!root.ui.cli_checking
                        running: !!root.ui.cli_checking
                        width: 16
                        height: 16
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    Text {
                        text: qsTr("CLI client")
                        font.pixelSize: 12
                        color: theme.muted
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    Text {
                        text: root.cliStatusText
                        font.pixelSize: 12
                        color: root.cliStatusColor
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    // Deliberately a flat native chip, not a ThemeButton:
                    // it sits in the compact status footer row, and a
                    // bordered 36px button would break the row's height.
                    Button {
                        visible: !root.ui.cli_checking && root.ui.cli_freshness === "outdated"
                        width: visible ? implicitWidth : 0
                        text: qsTr("Update")
                        flat: true
                        font.pixelSize: 12
                        topPadding: 4
                        bottomPadding: 4
                        anchors.verticalCenter: parent.verticalCenter
                        onClicked: root.appController.openDownloadPage()
                    }

                    // Bare re-check glyph: no button chrome, just the
                    // arrow with a small hover ring (3px around it) and
                    // a tooltip.
                    Button {
                        id: recheck
                        visible: !root.ui.cli_checking
                        padding: 3
                        background: Rectangle {
                            radius: height / 2
                            color: recheck.hovered ? theme.hoverBg : "transparent"
                        }
                        contentItem: Text {
                            text: "↻"
                            font.pixelSize: 12
                            color: theme.muted
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }
                        anchors.verticalCenter: parent.verticalCenter
                        ToolTip.text: qsTr("Check again")
                        ToolTip.visible: hovered
                        ToolTip.delay: 500
                        onClicked: root.appController.checkCli()
                    }
                }
            }
        }
    }
}