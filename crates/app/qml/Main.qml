import QtQuick
import QtQuick.Controls
import org.rustydrive.drivegui

ApplicationWindow {
    id: window
    width: 920
    height: 640
    visible: !controller.startMinimized || !controller.trayAvailable
    title: qsTr("Rusty Drive")

    AppController {
        id: controller
    }

    Component.onCompleted: {
        controller.initialize()
        updateState()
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
        var s = JSON.parse(controller.stateJson || '{}')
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
        }
    }

    Component {
        id: keyringHelpComp
        KeyringHelpView {
            appController: controller
            appState: window.appState
        }
    }

    Component {
        id: loginComp
        LoginView {
            appController: controller
            appState: window.appState
        }
    }

    Component {
        id: driveComp
        DriveView {
            appController: controller
            appState: window.appState
        }
    }
}
