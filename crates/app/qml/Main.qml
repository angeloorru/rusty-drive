import QtQuick
import QtQuick.Controls
import org.rustproton.drivegui

ApplicationWindow {
    id: window
    width: 920
    height: 640
    visible: !controller.startMinimized
    title: qsTr("Proton Drive")

    AppController {
        id: controller
    }

    Component.onCompleted: controller.initialize()

    Timer {
        // Tray/status updates are pushed instantly by the service; this
        // timer is only the Qt-side drain, so it can be short.
        interval: 50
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

    onCurrentScreenChanged: setSourceByScreen()

    onClosing: (close) => {
        if (!window.quitFlag) {
            close.accepted = false
            window.hide()
        }
    }

    Connections {
        target: controller
        function onStateJsonChanged() {
            var s = JSON.parse(controller.stateJson || '{}')
            if (s.screen && s.screen !== window.currentScreen)
                window.currentScreen = s.screen
            // Once the sync pair is running, the app lives in the tray:
            // hide the window (MEGA-style, no panel needed). A CLI
            // freshness notice keeps it visible once so the user sees it.
            if (s.sync && s.sync.status === 'running' && !window.syncHideDone
                    && s.cli_freshness !== 'outdated' && s.cli_freshness !== 'newer') {
                window.syncHideDone = true
                window.hide()
            }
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
            stateJson: controller.stateJson
        }
    }

    Component {
        id: keyringHelpComp
        KeyringHelpView {
            appController: controller
            stateJson: controller.stateJson
        }
    }

    Component {
        id: loginComp
        LoginView {
            appController: controller
            stateJson: controller.stateJson
        }
    }

    Component {
        id: driveComp
        DriveView {
            appController: controller
            stateJson: controller.stateJson
        }
    }
}
