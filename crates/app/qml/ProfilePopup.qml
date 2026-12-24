import QtQuick
import QtQuick.Controls

// Profile dropdown for the avatar circle in the drive view: identity,
// plan, storage, Start at login, the profile image picker, and Sign
// out. Must be instantiated at window level, NOT inside a view: a Qt
// 6.10 regression hangs Popup.open() for popups created inside
// Loader-loaded items. Main.qml owns the instance and wires the
// signals to the controller.
Popup {
    id: popup
    required property var theme
    required property var controller
    required property var appState
    // True while the drive screen is the active screen: the dropdown
    // belongs to it and renders nothing anywhere else.
    property bool driveScreenActive: true
    // Bottom-left of the avatar in window coordinates (Main.qml maps
    // it; the window lookup is unreliable inside the popup's own
    // bindings), plus its width for right-alignment.
    required property point anchorBottomLeft
    property real anchorWidth: 44

    signal browseProfileImageRequested()
    signal removeProfileImageRequested()
    signal autostartToggled(bool enabled)
    signal signOutRequested()

    // Closes itself once an image install or removal lands (the state's
    // image URL changes). Failures set profile_error, which is shown
    // inline below instead of closing the popup.
    property string imageUrl: (popup.appState.profile_image_url || "")
    onImageUrlChanged: {
        if (popup.opened)
            popup.close()
    }

    width: 280
    padding: 14
    // dim enables the modeless scrim below (without it the
    // Overlay.modeless item is never created).
    dim: true
    // A dimming scrim behind the popup. Deliberately non-modal and
    // visible only on the drive screen: if closing ever fails in some
    // environment, the popup can neither block input nor show anything
    // on other screens. It also handles outside clicks (including
    // re-clicks on the avatar), which the closePolicy alone gets wrong
    // because the press closes the popup before the avatar's own click
    // handler runs.
    Overlay.modeless: Rectangle {
        visible: popup.driveScreenActive
        color: Qt.rgba(0, 0, 0, 0.35)
        MouseArea {
            anchors.fill: parent
            onClicked: popup.close()
        }
    }
    closePolicy: Popup.CloseOnEscape

    // Keyboard users land on the first control instead of continuing
    // the window's tab order behind the popup.
    onOpened: startAtLoginCheck.forceActiveFocus()

    // Who is signed in; helpers moved here from the old account panel
    // in the status card.
    property var account: popup.appState.account || {}
    property real usedFraction: {
        const max = account.max_space || 0
        if (max <= 0)
            return 0
        return Math.min(1, Math.max(0, account.used_space / max))
    }
    function gib(bytes) {
        return (bytes / 1073741824).toFixed(1) + " GiB"
    }

    // Below the avatar, right-aligned with it. The anchor point is
    // passed in from Main.qml, so these are plain arithmetic.
    x: popup.anchorBottomLeft.x + popup.anchorWidth - popup.width
    y: popup.anchorBottomLeft.y + 8

    background: Rectangle {
        radius: 8
        color: popup.theme.card
        border.color: popup.theme.border
        border.width: 1
    }

    // Thin divider with breathing room above and below it. Account-only
    // separators hide while no account data is available.
    component PopupSeparator: Item {
        property bool accountOnly: false
        visible: !accountOnly || !!popup.appState.account
        width: parent.width
        height: 13
        Rectangle {
            width: parent.width
            height: 1
            y: 6
            color: popup.theme.controlBorder
        }
    }

    contentItem: Column {
        // The dropdown belongs to the drive screen only; never render
        // its content anywhere else.
        opacity: popup.driveScreenActive ? 1 : 0
        spacing: 6

        // Identity block (who is signed in); hidden until a fetch
        // succeeds. Plain Text instead of SelectableText: the selection
        // overlay would swallow clicks inside the popup.
        Column {
            visible: !!popup.appState.account
            width: parent.width
            spacing: 6
            Text {
                width: parent.width
                text: popup.account.display_name
                    || popup.account.email || ""
                visible: text.length > 0
                textFormat: Text.PlainText
                font.pixelSize: 14
                font.bold: true
                color: popup.theme.text
                wrapMode: Text.WordWrap
            }
            Text {
                width: parent.width
                visible: !!popup.account.display_name
                    && !!popup.account.email
                text: popup.account.email || ""
                textFormat: Text.PlainText
                font.pixelSize: 12
                color: popup.theme.muted
                wrapMode: Text.WordWrap
            }
        }

        PopupSeparator { accountOnly: true }

        // Plan and storage usage, grouped under the identity.
        Column {
            visible: !!popup.appState.account
            width: parent.width
            spacing: 6
            Text {
                width: parent.width
                visible: (popup.account.plan || "").length > 0
                text: popup.account.plan || ""
                textFormat: Text.PlainText
                font.pixelSize: 12
                color: popup.theme.muted
            }
            Text {
                width: parent.width
                text: qsTr("%1 of %2 used")
                    .arg(popup.gib(popup.account.used_space || 0))
                    .arg(popup.gib(popup.account.max_space || 0))
                textFormat: Text.PlainText
                font.pixelSize: 12
                color: popup.theme.muted
            }
            // Storage usage bar.
            Rectangle {
                width: parent.width
                height: 8
                radius: 4
                color: popup.theme.controlBorder
                Rectangle {
                    height: parent.height
                    width: parent.width * popup.usedFraction
                    radius: 4
                    color: popup.theme.accent
                }
            }
            Text {
                width: parent.width
                visible: !!popup.account.stale
                textFormat: Text.PlainText
                text: qsTr("Last known values, updated %1").arg(Qt.formatDateTime(new Date((popup.account.updated_at || 0) * 1000), "hh:mm"))
                font.pixelSize: 12
                color: popup.theme.warn
                wrapMode: Text.WordWrap
            }
        }

        PopupSeparator { accountOnly: true }

        // Picker and validation failures surface right here: portal
        // failures land in pickerError, install/removal failures in the
        // state's dedicated profile_error.
        Text {
            width: parent.width
            visible: (popup.appState.profile_error || "").length > 0
                || popup.controller.pickerError.length > 0
            text: popup.appState.profile_error || popup.controller.pickerError || ""
            textFormat: Text.PlainText
            font.pixelSize: 12
            color: popup.theme.error
            wrapMode: Text.WordWrap
        }

        ThemeCheckBox {
            id: startAtLoginCheck
            theme: popup.theme
            text: qsTr("Start at login")
            checked: !!(popup.appState.sync && popup.appState.sync.autostart)
            font.pixelSize: 12
            onToggled: popup.autostartToggled(checked)
        }

        // The image picker is its own preference, separate from the
        // autostart toggle.
        PopupSeparator { }
        ThemeButton {
            width: parent.width
            // Flips to removing once an image is installed.
            text: popup.appState.profile_image_url
                ? qsTr("Remove profile image")
                : qsTr("Add profile image")
            enabled: !popup.controller.pickerOpen
            onClicked: popup.appState.profile_image_url
                ? popup.removeProfileImageRequested()
                : popup.browseProfileImageRequested()
        }

        // Sign out is its own group: an account action, not a
        // preference.
        PopupSeparator { }
        ThemeButton {
            width: parent.width
            text: qsTr("Sign out")
            onClicked: {
                // Close immediately, before the state round-trip, so
                // the dropdown never survives the screen switch.
                popup.close()
                popup.signOutRequested()
            }
        }
    }
}
