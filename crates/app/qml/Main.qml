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
                  remote_root: "/my-files", last_result: "Scanning…",
                  excluded: ["docs", "docs/a.txt"] },
                { status: "paused", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", emptied: true, excluded: [],
                  last_result: "Local folder is empty" },
                { status: "paused", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", user_paused: true, excluded: [],
                  last_result: "Paused" },
                { status: "offline", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", excluded: [],
                  last_result: "Offline" }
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
            // A ThemeButton with text must size itself: the zero-width
            // regression is invisible to creation checks alone.
            const smokeBtn = Qt.createComponent("ThemeButton.qml")
                .createObject(window, { text: "smoke button" })
            if (smokeBtn && smokeBtn.implicitWidth > 0 && smokeBtn.width > 0) {
                smokeBtn.destroy()
            } else {
                console.error("views smoke: ThemeButton has no implicit width")
                window.smokeAllOk = false
                if (smokeBtn)
                    smokeBtn.destroy()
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
            selectiveSyncPopup.open()
            // The picker rows must actually render with their model
            // values bound (a component extraction once broke this and
            // the failure only showed up here): the smoke state carries
            // two listing items (docs + a.txt), so the first row must
            // read "docs" in both probes.
            if (selectiveSyncPopup.debugRowCount < 3
                    || selectiveSyncPopup.debugFirstName !== "docs"
                    || selectiveSyncPopup.debugFirstRel !== "docs") {
                window.smokeAllOk = false
            }
            selectiveSyncPopup.close()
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
        // A real tiny PNG written by main.rs in smoke mode, so the
        // avatar exercises the Image/Canvas path, not just the
        // silhouette fallback.
        profile_image_url: "file:///tmp/rd-smoke-avatar.png",
        exclusion_picker: {
            open: true, gen: 1, busy: false, path: "",
            items: [
                { name: "docs", rel: "docs", is_dir: true },
                { name: "a.txt", rel: "a.txt", is_dir: false }
            ]
        }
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
            : Qt.rgba(0.62, 0.66, 0.71)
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
        // the next screen. Same for the selective sync picker.
        if (window.currentScreen !== "drive" && profilePopup.opened)
            profilePopup.close()
        if (window.currentScreen !== "drive" && selectiveSyncPopup.opened)
            selectiveSyncPopup.close()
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
        // state: bring the window up so the user can act on it. A
        // user-initiated pause is not a problem; the app stays in the
        // tray like any other running state.
        if (s.sync && s.sync.status === 'paused' && !s.sync.user_paused) {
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
            onSelectiveSyncRequested: selectiveSyncPopup.open()
        }
    }


    // Bottom-left of the avatar circle in window coordinates, mapped
    // here because the window is reliable at this scope (the popup's
    // own window lookup is not); falls back to the window's top-right
    // corner when the drive view is not loaded (smoke runs).
    property point popupAnchor: {
        const view = screenLoader.item
        if (view && view.avatarCircle)
            return view.avatarCircle.mapToItem(window.contentItem, 0,
                                                view.avatarCircle.height)
        return Qt.point(window.width - 12, 12)
    }

    // Profile popup, opened by the avatar circle in the drive view.
    // Lives at window level on purpose (see ProfilePopup.qml: the Qt
    // 6.10 popup-in-Loader hang), wired to the controller here.
    ProfilePopup {
        id: profilePopup
        theme: window.theme
        controller: controller
        appState: window.appState
        driveScreenActive: window.currentScreen === "drive"
        anchorBottomLeft: window.popupAnchor
        anchorWidth: screenLoader.item && screenLoader.item.avatarCircle
            ? screenLoader.item.avatarCircle.width : 44
        onBrowseProfileImageRequested: controller.browseProfileImage()
        onRemoveProfileImageRequested: controller.removeProfileImage()
        onAutostartToggled: (value) => controller.setAutostart(value)
        onSignOutRequested: controller.signOut()
    }

    // Selective sync picker, opened by the radio option in the drive
    // view's pair forms. Window scope for the same Qt 6.10 reason as
    // ProfilePopup; it drives the controller itself.
    SelectiveSyncPopup {
        id: selectiveSyncPopup
        theme: window.theme
        controller: controller
        appState: window.appState
        driveScreenActive: window.currentScreen === "drive"
    }

}
