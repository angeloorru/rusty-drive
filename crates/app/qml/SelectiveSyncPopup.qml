import QtQuick
import QtQuick.Controls

// Selective sync picker: lists the remote tree (folders and files) and
// lets the user mark paths to exclude. Excluded paths never sync locally;
// already-synced local copies stay in place, frozen and untracked.
// Must be instantiated at window level, NOT inside a view: a Qt 6.10
// regression hangs Popup.open() for popups created inside Loader-loaded
// items. Main.qml owns the instance; the listing data comes from the
// service through appState.exclusion_picker.
Popup {
    id: popup
    required property var theme
    required property var controller
    required property var appState
    // True while the drive screen is the active screen: the popup belongs
    // to it and renders nothing anywhere else.
    property bool driveScreenActive: true

    width: 460
    height: 540
    padding: 16
    dim: true
    modal: true
    closePolicy: Popup.CloseOnEscape
    // Centered on the window. Deliberately non-modal scrim handling like
    // the profile popup: an outside click closes, escape closes.
    x: Math.round((popup.parent.width - popup.width) / 2)
    y: Math.round((popup.parent.height - popup.height) / 2)

    Overlay.modal: Rectangle {
        visible: popup.driveScreenActive
        color: Qt.rgba(0, 0, 0, 0.35)
        MouseArea {
            anchors.fill: parent
            onClicked: popup.close()
        }
    }

    background: Rectangle {
        radius: 8
        color: popup.theme.card
        border.color: popup.theme.border
        border.width: 1
    }

    // Picker listing state from the service; empty object in smoke runs.
    property var picker: popup.appState.exclusion_picker || {}
    property var excluded: (popup.appState.sync
                            && popup.appState.sync.excluded) || []
    property var items: popup.picker.items || []
    property string currentPath: popup.picker.path || ""

    // Local selection, seeded from the saved set when the popup opens.
    // A tick counter makes bindings re-evaluate after JS array mutation.
    property var pending: []
    property int toggleTick: 0

    onOpened: {
        popup.pending = popup.excluded.slice()
        popup.toggleTick++
        popup.controller.openExclusionPicker()
    }
    onClosed: popup.controller.closeExclusionPicker()

    // A saved exclusion set lands as an excluded-list change: close.
    property string excludedJson: JSON.stringify(popup.excluded)
    onExcludedJsonChanged: {
        if (popup.opened)
            popup.close()
    }

    function isExcluded(rel) {
        const tick = popup.toggleTick // binding dependency
        return popup.pending.indexOf(rel) >= 0
    }
    function toggle(rel) {
        const i = popup.pending.indexOf(rel)
        if (i >= 0)
            popup.pending.splice(i, 1)
        else
            popup.pending.push(rel)
        popup.toggleTick++
    }
    function openPath(rel) {
        popup.controller.exclusionPickerList(rel)
    }
    function goBack() {
        const p = popup.currentPath
        const i = p.lastIndexOf("/")
        popup.controller.exclusionPickerList(i < 0 ? "" : p.substring(0, i))
    }

    contentItem: Column {
        opacity: popup.driveScreenActive ? 1 : 0
        spacing: 10

        Label {
            text: qsTr("Selective sync")
            font.pixelSize: 18
            font.bold: true
            color: popup.theme.text
        }
        Label {
            width: parent.width
            wrapMode: Text.Wrap
            font.pixelSize: 12
            color: popup.theme.muted
            text: qsTr("Excluded folders and files stay in the cloud and never sync to this device.")
        }

        // Current folder + back navigation.
        Row {
            width: parent.width
            spacing: 8
            ThemeButton {
                id: backBtn
                text: qsTr("Back")
                visible: popup.currentPath.length > 0
                enabled: popup.picker.busy !== true
                onClicked: popup.goBack()
            }
            Label {
                width: parent.width - (backBtn.visible ? backBtn.width + parent.spacing : 0)
                elide: Text.ElideMiddle
                verticalAlignment: Text.AlignVCenter
                height: backBtn.height
                font.pixelSize: 12
                color: popup.theme.muted
                text: popup.currentPath.length > 0 ? popup.currentPath : qsTr("My Files")
            }
        }

        // The listing.
        Flickable {
            width: parent.width
            height: 320
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            contentWidth: parent.width
            contentHeight: listCol.height

            Column {
                id: listCol
                width: parent.width
                spacing: 2

                BusyIndicator {
                    visible: popup.picker.busy === true
                    running: popup.picker.busy === true
                    anchors.horizontalCenter: parent.horizontalCenter
                }

                Repeater {
                    model: popup.items
                    delegate: Rectangle {
                        id: row
                        width: listCol.width
                        height: 34
                        radius: 6
                        color: rowMouse.containsMouse ? popup.theme.hoverBg
                                                       : "transparent"
                        MouseArea {
                            id: rowMouse
                            anchors.fill: parent
                            enabled: modelData.is_dir
                            hoverEnabled: true
                            cursorShape: modelData.is_dir
                                ? Qt.PointingHandCursor : Qt.ArrowCursor
                            onClicked: popup.openPath(modelData.rel)
                        }
                        Row {
                            anchors.fill: parent
                            anchors.leftMargin: 6
                            spacing: 8
                            ThemeCheckBox {
                                id: rowChk
                                theme: popup.theme
                                checked: popup.isExcluded(modelData.rel)
                                onClicked: popup.toggle(modelData.rel)
                                anchors.verticalCenter: parent.verticalCenter
                            }
                            Label {
                                anchors.verticalCenter: parent.verticalCenter
                                width: parent.width - rowChk.width - parent.spacing
                                elide: Text.ElideRight
                                font.bold: modelData.is_dir
                                color: popup.theme.text
                                text: modelData.is_dir ? modelData.name + "/"
                                                       : modelData.name
                            }
                        }
                    }
                }
            }
        }

        Label {
            width: parent.width
            wrapMode: Text.Wrap
            font.pixelSize: 12
            color: popup.theme.error
            visible: popup.picker.error !== null
                     && popup.picker.error !== undefined
                     && popup.picker.error.length > 0
            text: popup.picker.error || ""
        }

        Row {
            anchors.right: parent.right
            spacing: 8
            ThemeButton {
                primary: true
                text: qsTr("Save")
                enabled: popup.picker.busy !== true
                onClicked: popup.controller.setExclusions(
                    JSON.stringify(popup.pending))
            }
            ThemeButton {
                text: qsTr("Cancel")
                onClicked: popup.close()
            }
        }
    }
}
