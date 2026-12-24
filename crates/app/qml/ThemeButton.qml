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
}
