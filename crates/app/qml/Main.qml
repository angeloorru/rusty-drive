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
            let allOk = true
            const views = [cliMissingComp, keyringHelpComp, loginComp, driveComp]
            for (let i = 0; i < views.length; i++) {
                const obj = views[i].createObject(window, {})
                if (obj) {
                    obj.destroy()
                } else {
                    console.error("views smoke: component " + i + " failed to create")
                    allOk = false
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
                allOk = false
            }
            // The status card variants exercise the state-derived
            // bindings (spinner, check, problem headings, path line)
            // plus the paused restore row and the autostart footer.
            const driveStates = [
                { status: "running", settled: true, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", last_result: "Up to date",
                  autostart: true },
                { status: "syncing", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", last_result: "Scanning…" },
                { status: "paused", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", emptied: true,
                  last_result: "Local folder is empty" },
                { status: "offline", settled: false, local_root: "/home/ao/Drive",
                  remote_root: "/my-files", last_result: "Offline" }
            ]
            for (let d = 0; d < driveStates.length; d++) {
                window.appState = { sync: driveStates[d] }
                const driveObj = driveComp.createObject(window, {})
                if (driveObj) {
                    driveObj.destroy()
                } else {
                    console.error("views smoke: drive state " + d + " failed to create")
                    allOk = false
                }
            }
            window.appState = {}
            console.log(allOk ? "views smoke OK" : "views smoke FAILED")
            Qt.exit(allOk ? 0 : 1)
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

    onCurrentScreenChanged: setSourceByScreen()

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
        }
    }
}
