import QtQuick
import QtQuick.Controls

// Pointer-only checkbox drawn natively by the active style. Focus stays
// off so no style draws a focus ring around the label.
CheckBox {
    focusPolicy: Qt.NoFocus
}
