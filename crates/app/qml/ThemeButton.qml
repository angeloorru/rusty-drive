import QtQuick
import QtQuick.Controls

// Convention for the app's buttons: at most one primary per view
// (highlighted, so the style fills it with the accent color), the rest
// neutral, all drawn natively by the active style like every other
// view's buttons. Focus is keyboard-only: a mouse click activates
// without taking focus, so nothing flashes a focus ring after a click
// and a clicked secondary never looks like a primary.
Button {
    id: btn
    property bool primary: false
    focusPolicy: Qt.TabFocus
    highlighted: btn.primary

    // The platform style draws flat white secondaries on light themes,
    // which disappear on the white card: two overlays add the missing
    // border plus hover/pressed feedback ON TOP of the native chrome.
    // Hidden on dark themes, where the native chrome already reads.
    readonly property bool lightScheme: Qt.styleHints.colorScheme !== Qt.Dark

    Rectangle {
        anchors.fill: parent
        radius: 4
        visible: btn.lightScheme && !btn.primary
        color: "transparent"
        border.width: 1
        border.color: btn.down
            ? Qt.rgba(btn.palette.highlight.r, btn.palette.highlight.g,
                      btn.palette.highlight.b, 0.7)
            : btn.hovered
              ? Qt.rgba(btn.palette.highlight.r, btn.palette.highlight.g,
                        btn.palette.highlight.b, 0.45)
              : Qt.rgba(btn.palette.mid.r, btn.palette.mid.g, btn.palette.mid.b, 0.8)
    }
    Rectangle {
        anchors.fill: parent
        radius: 4
        visible: btn.lightScheme && !btn.primary && btn.hovered
        color: Qt.rgba(btn.palette.highlight.r, btn.palette.highlight.g,
                       btn.palette.highlight.b, btn.down ? 0.14 : 0.07)
    }
}
