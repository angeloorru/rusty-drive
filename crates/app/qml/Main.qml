import QtQuick
import QtQuick.Controls
import org.rustydrive.drivegui

ApplicationWindow {
    id: window
    width: 920
    height: 640
    // Fixed-size window: resizing edges and the maximize button are off.
    minimumWidth: 920
    maximumWidth: 920
    minimumHeight: 640
    maximumHeight: 640
    flags: Qt.Window | Qt.WindowTitleHint | Qt.WindowSystemMenuHint
           | Qt.WindowMinimizeButtonHint | Qt.WindowCloseButtonHint
    visible: !controller.startMinimized || !controller.trayAvailable
    title: qsTr("Rusty Drive")

    AppController {
        id: controller
    }

    Component.onCompleted: {
        // Smoke mode: loading Main.qml only renders the loading screen,
        // so a one-shot timer (running inside exec, where Qt.exit works)
        // instantiates every view instead of starting the app.
        if (controller.smokeViews) {
            smokeCheck.start()
            return
        }
        controller.initialize()
        updateState()
    }

    // Instantiates every view (shared components included) with the real
    // controller and a fake state, then quits with the verdict code that
    // main.rs reads from exec(). Runs before initialize(), so the views
    // bind against the controller and an empty state.
    Timer {
        id: smokeCheck
        interval: 0
        repeat: false
        onTriggered: {
            window.smokeAllOk = true
            const views = [cliMissingComp, keyringHelpComp, loginComp, driveComp]
            for (let i = 0; i < views.length; i++) {
                const obj = views[i].createObject(window, {})
                if (obj) {
                    obj.destroy()
                } else {
                    console.error("views smoke: component " + i + " failed to create")
                    window.smokeAllOk = false
                }
            }
            // The busy + error variant exercises the waiting panel,
            // notices, and the Cancel-morph button.
            window.appState = { busy: true, error: "smoke error",
                                login_url: "https://example.invalid/",
                                cli_version: "0.9.0", cli_tested: "0.9.0",
                                cli_freshness: "current",
                                sync: { status: "unconfigured" } }
            const busyObj = loginComp.createObject(window, {})
            if (busyObj) {
                busyObj.destroy()
            } else {
                console.error("views smoke: busy login view failed to create")
                window.smokeAllOk = false
            }
            // The status card variants exercise the state-derived
            // bindings (spinner, check, problem headings, path line)
            // plus the paused restore row and the profile popup. The
            // first pass uses the account-carrying state so the avatar
            // circle and the popup contents get exercised (the image
            // path is empty, so the silhouette fallback is exercised);
            // the rest stay account-less (the popup must tolerate a
            // missing account).
            const driveStates = [
                { status: "syncing", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", last_result: "Scanning…" },
                { status: "paused", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", emptied: true,
                  last_result: "Local folder is empty" },
                { status: "offline", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", last_result: "Offline" }
            ]
            window.appState = window.smokeAccountState
            const accountObj = driveComp.createObject(window, {})
            if (accountObj) {
                accountObj.destroy()
            } else {
                console.error("views smoke: account drive state failed to create")
                window.smokeAllOk = false
            }
            for (let d = 0; d < driveStates.length; d++) {
                window.appState = { sync: driveStates[d] }
                const driveObj = driveComp.createObject(window, {})
                if (driveObj) {
                    driveObj.destroy()
                } else {
                    console.error("views smoke: drive state " + d + " failed to create")
                    window.smokeAllOk = false
                }
            }
            smokePopupCheck.start()
        }
    }

    // Opens and closes the profile popup against the account-carrying
    // state, then finishes the smoke run. Runs on a delay instead of the
    // zero timer: opening during startup's first frames hangs on Qt 6.10.
    Timer {
        id: smokePopupCheck
        interval: 500
        repeat: false
        onTriggered: {
            window.appState = window.smokeAccountState
            profilePopup.open()
            profilePopup.close()
            window.appState = {}
            console.log(window.smokeAllOk ? "views smoke OK" : "views smoke FAILED")
            Qt.exit(window.smokeAllOk ? 0 : 1)
        }
    }

    Timer {
        // State updates wake the controller through a queued invocation;
        // this slower safety net also drains tray events and recovers any
        // missed wake-up.
        interval: 250
        running: true
        repeat: true
        onTriggered: controller.pollEvents()
    }

    // The active screen switches only when the serialized screen changes,
    // so per-view state updates (busy, error, …) never recreate the view.
    property string currentScreen: "loading"
    // Close-to-tray: closing hides; only an explicit quit really quits.
    property bool quitFlag: false
    property bool syncHideDone: false
    // Smoke-test bookkeeping: verdict and the account-carrying drive
    // state for the popup check.
    property bool smokeAllOk: true
    property var smokeAccountState: ({
        sync: { status: "running", settled: true, local_root: "/home/ao/Drive",
                remote_root: "/my-files", last_result: "Up to date",
                autostart: true },
        account: { display_name: "Ao", email: "ao@proton.me",
                   plan: "Proton Free", used_space: 1288490189,
                   max_space: 5368709120, stale: false, updated_at: 0 },
        profile_image: ""
    })
    // Parsed state shared with the child views, parsed once per update.
    property var appState: ({})

    // Shared palette-aware theme. All colors derive from the active
    // Fusion palette (which follows the system light/dark preference) so
    // every view reads correctly in both themes.
    property QtObject theme: QtObject {
        readonly property bool dark: Qt.styleHints.colorScheme === Qt.Dark
        readonly property color text: window.palette.text
        readonly property color muted: window.palette.placeholderText
        readonly property color panel: window.palette.window
        readonly property color card: window.palette.base
        readonly property color border: Qt.rgba(window.palette.mid.r, window.palette.mid.g,
                                                window.palette.mid.b, 0.4)
        // Borders on controls and popup separators: palette.mid is too
        // bright on dark backgrounds (reads as a white line), so dark
        // mode gets a mid-gray instead.
        readonly property color controlBorder: dark
            ? Qt.rgba(muted.r, muted.g, muted.b, 0.6)
            : border
        readonly property color error: dark ? "#f2b8b5" : "#b3261e"
        readonly property color ok: dark ? "#a5d6a7" : "#1e7d32"
        readonly property color warn: dark ? "#e6c35c" : "#8a6d00"
        readonly property color errorBg: Qt.rgba(error.r, error.g, error.b, 0.12)
        readonly property color warnBg: Qt.rgba(warn.r, warn.g, warn.b, 0.12)
        readonly property color accent: window.palette.highlight
        readonly property color accentBg: Qt.rgba(accent.r, accent.g, accent.b, 0.12)
        readonly property color hoverBg: Qt.rgba(accent.r, accent.g, accent.b, 0.06)
        // Text selection (SelectableText): a slightly brighter blue on
        // dark backgrounds so the highlight stands out, white text on
        // both. Tuned per scheme instead of taking the Fusion palette,
        // which is too dark in dark mode.
        readonly property color selectionBg: dark ? "#3d7dd8" : "#308cc6"
        readonly property color selectionText: "#ffffff"
    }

    onCurrentScreenChanged: {
        // The profile popup belongs to the drive screen: signing out
        // (or any other screen switch) must not leave it floating over
        // the next screen.
        if (window.currentScreen !== "drive" && profilePopup.opened)
            profilePopup.close()
        setSourceByScreen()
    }

    onClosing: (close) => {
        if (!window.quitFlag) {
            close.accepted = false
            if (!controller.trayAvailable) {
                // No tray to restore the window from: closing quits.
                controller.requestQuit()
            } else {
                window.hide()
            }
        }
    }

    function updateState() {
        const s = JSON.parse(controller.stateJson || '{}')
        window.appState = s
        if (s.screen && s.screen !== window.currentScreen)
            window.currentScreen = s.screen
        // Without a tray the window is the only way back in: keep it up.
        if (!controller.trayAvailable) {
            if (!window.visible) {
                window.show()
                window.raise()
                window.requestActivate()
            }
            return
        }
        // A paused sync (missing or emptied local folder) is a problem
        // state: bring the window up so the user can act on it.
        if (s.sync && s.sync.status === 'paused') {
            window.syncHideDone = false
            if (!window.visible) {
                window.show()
                window.raise()
                window.requestActivate()
            }
            return
        }
        // Once the sync pair is running, the app lives in the tray:
        // hide the window (MEGA-style, no panel needed). A CLI
        // freshness notice keeps it visible once so the user sees it.
        if (controller.trayAvailable && s.sync && s.sync.status === 'running'
                && !window.syncHideDone
                && s.cli_freshness !== 'outdated' && s.cli_freshness !== 'newer') {
            window.syncHideDone = true
            window.hide()
        }
    }

    Connections {
        target: controller
        function onStateJsonChanged() {
            window.updateState()
        }
        function onShowWindowRequested() {
            window.show()
            window.raise()
            window.requestActivate()
        }
        function onQuitRequested() {
            window.quitFlag = true
            Qt.quit()
        }
    }

    function setSourceByScreen() {
        switch (window.currentScreen) {
        case 'cli_missing':
            screenLoader.sourceComponent = cliMissingComp
            break
        case 'keyring_help':
            screenLoader.sourceComponent = keyringHelpComp
            break
        case 'login':
            screenLoader.sourceComponent = loginComp
            break
        case 'drive':
            screenLoader.sourceComponent = driveComp
            break
        default:
            screenLoader.sourceComponent = loadingComp
        }
    }

    Loader {
        id: screenLoader
        anchors.fill: parent
        sourceComponent: loadingComp
    }

    Component {
        id: loadingComp
        Item {
            BusyIndicator {
                anchors.centerIn: parent
            }
        }
    }

    Component {
        id: cliMissingComp
        CliMissingView {
            appController: controller
            appState: window.appState
            theme: window.theme
        }
    }

    Component {
        id: keyringHelpComp
        KeyringHelpView {
            appController: controller
            appState: window.appState
            theme: window.theme
        }
    }

    Component {
        id: loginComp
        LoginView {
            appController: controller
            appState: window.appState
            theme: window.theme
        }
    }

    Component {
        id: driveComp
        DriveView {
            appController: controller
            appState: window.appState
            theme: window.theme
            onAccountRequested: profilePopup.open()
        }
    }

    // Closes the profile popup once an image install or removal lands
    // (both bump the state's profile_image_version) or an error arrives
    // (a failed pick sets state.error, and the status card pill behind
    // the popup is where it renders).
    property int watchedProfileImageVersion: (window.appState.profile_image_version || 0)
    onWatchedProfileImageVersionChanged: {
        if (profilePopup.opened)
            profilePopup.close()
    }
    property string watchedError: (window.appState.error || "")
    onWatchedErrorChanged: {
        if (profilePopup.opened)
            profilePopup.close()
    }

    // Profile popup, opened by the avatar circle in the drive view.
    // Lives at window level on purpose: a Qt 6.10 regression hangs
    // Popup.open() for popups created inside Loader-loaded items, so it
    // cannot be declared in DriveView (which the screen Loader creates).
    Popup {
        id: profilePopup
        width: 280
        padding: 14
        // dim enables the modeless scrim below (without it the
        // Overlay.modeless item is never created).
        dim: true
        // A dimming scrim behind the popup. Deliberately non-modal and
        // visible only on the drive screen: if closing ever fails in
        // some environment, the popup can neither block input nor show
        // anything on other screens. It also handles outside clicks
        // (including re-clicks on the avatar), which the closePolicy
        // alone gets wrong because the press closes the popup before
        // the avatar's own click handler runs.
        Overlay.modeless: Rectangle {
            visible: window.currentScreen === "drive"
            color: Qt.rgba(0, 0, 0, 0.35)
            MouseArea {
                anchors.fill: parent
                onClicked: profilePopup.close()
            }
        }
        closePolicy: Popup.CloseOnEscape

        // Who is signed in; helpers moved here from the old account
        // panel in the status card.
        property var account: window.appState.account || {}
        property real usedFraction: {
            const max = account.max_space || 0
            if (max <= 0)
                return 0
            return Math.min(1, Math.max(0, account.used_space / max))
        }
        function gib(bytes) {
            return (bytes / 1073741824).toFixed(1) + " GiB"
        }

        // Bound to the avatar's geometry (below it, right-aligned) so
        // the position is always correct when the popup shows. The
        // avatar lives in the Loader-loaded DriveView; fall back to the
        // window's top-right corner when it is not there (smoke runs).
        x: {
            const view = screenLoader.item
            if (view && view.avatarCircle)
                return view.avatarCircle.mapToItem(window.contentItem, 0, view.avatarCircle.height).x
                    + view.avatarCircle.width - profilePopup.width
            return window.width - profilePopup.width - 12
        }
        y: {
            const view = screenLoader.item
            if (view && view.avatarCircle)
                return view.avatarCircle.mapToItem(window.contentItem, 0, view.avatarCircle.height).y + 8
            return 12
        }

        background: Rectangle {
            radius: 8
            color: window.theme.card
            border.color: window.theme.border
            border.width: 1
        }

        contentItem: Column {
            // The dropdown belongs to the drive screen only; never
            // render its content anywhere else.
            opacity: window.currentScreen === "drive" ? 1 : 0
            spacing: 6

            // Identity block (who is signed in); hidden until a fetch
            // succeeds. Plain Text instead of SelectableText: the
            // selection overlay would swallow clicks inside the popup.
            Column {
                visible: !!window.appState.account
                width: parent.width
                spacing: 6
                Text {
                    width: parent.width
                    text: profilePopup.account.display_name
                        || profilePopup.account.email || ""
                    visible: text.length > 0
                    textFormat: Text.PlainText
                    font.pixelSize: 14
                    font.bold: true
                    color: window.theme.text
                    wrapMode: Text.WordWrap
                }
                Text {
                    width: parent.width
                    visible: !!profilePopup.account.display_name
                        && !!profilePopup.account.email
                    text: profilePopup.account.email || ""
                    textFormat: Text.PlainText
                    font.pixelSize: 12
                    color: window.theme.muted
                    wrapMode: Text.WordWrap
                }
            }

            // Separator line with breathing room above and below it.
            Item {
                visible: !!window.appState.account
                width: parent.width
                height: 13
                Rectangle {
                    width: parent.width
                    height: 1
                    y: 6
                    color: window.theme.controlBorder
                }
            }

            // Plan and storage usage, grouped under the identity.
            Column {
                visible: !!window.appState.account
                width: parent.width
                spacing: 6
                Text {
                    width: parent.width
                    visible: (profilePopup.account.plan || "").length > 0
                    text: profilePopup.account.plan || ""
                    textFormat: Text.PlainText
                    font.pixelSize: 12
                    color: window.theme.muted
                }
                Text {
                    width: parent.width
                    text: qsTr("%1 of %2 used")
                        .arg(profilePopup.gib(profilePopup.account.used_space || 0))
                        .arg(profilePopup.gib(profilePopup.account.max_space || 0))
                    textFormat: Text.PlainText
                    font.pixelSize: 12
                    color: window.theme.muted
                }
                // Storage usage bar.
                Rectangle {
                    width: parent.width
                    height: 8
                    radius: 4
                    color: window.theme.controlBorder
                    Rectangle {
                        height: parent.height
                        width: parent.width * profilePopup.usedFraction
                        radius: 4
                        color: window.theme.accent
                    }
                }
                Text {
                    width: parent.width
                    visible: !!profilePopup.account.stale
                    textFormat: Text.PlainText
                    text: qsTr("Last known values, updated %1").arg(Qt.formatDateTime(new Date((profilePopup.account.updated_at || 0) * 1000), "hh:mm"))
                    font.pixelSize: 12
                    color: window.theme.warn
                    wrapMode: Text.WordWrap
                }
            }

            // Separator line with breathing room above and below it.
            Item {
                visible: !!window.appState.account
                width: parent.width
                height: 13
                Rectangle {
                    width: parent.width
                    height: 1
                    y: 6
                    color: window.theme.controlBorder
                }
            }

            // Portal failures land in pickerError (the pair forms show it
            // too); surface it here so a failed pick is not invisible
            // from the status view.
            Text {
                width: parent.width
                visible: controller.pickerError.length > 0
                text: controller.pickerError
                textFormat: Text.PlainText
                font.pixelSize: 12
                color: window.theme.error
                wrapMode: Text.WordWrap
            }

            ThemeCheckBox {
                text: qsTr("Start at login")
                checked: !!(window.appState.sync && window.appState.sync.autostart)
                font.pixelSize: 12
                onToggled: controller.setAutostart(checked)
            }

            // The image picker is its own preference, separate from the
            // autostart toggle. Separator line with breathing room above
            // and below it.
            Item {
                width: parent.width
                height: 13
                Rectangle {
                    width: parent.width
                    height: 1
                    y: 6
                    color: window.theme.controlBorder
                }
            }
            ThemeButton {
                width: parent.width
                // Flips to removing once an image is installed.
                text: window.appState.profile_image
                    ? qsTr("Remove profile image")
                    : qsTr("Add profile image")
                enabled: !controller.pickerOpen
                onClicked: window.appState.profile_image
                    ? controller.removeProfileImage()
                    : controller.browseProfileImage()
            }

            // Sign out is its own group: an account action, not a
            // preference. Separator line with breathing room above and
            // below it.
            Item {
                width: parent.width
                height: 13
                Rectangle {
                    width: parent.width
                    height: 1
                    y: 6
                    color: window.theme.controlBorder
                }
            }
            ThemeButton {
                width: parent.width
                text: qsTr("Sign out")
                onClicked: {
                    // Close immediately, before the state round-trip,
                    // so the dropdown never survives the screen switch.
                    profilePopup.close()
                    controller.signOut()
                }
            }
        }
    }
}
