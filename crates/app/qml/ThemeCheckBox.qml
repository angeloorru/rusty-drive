import QtQuick
import QtQuick.Controls

// Pointer-only checkbox drawn natively by the active style. The name is
// a convention marker, not a promise of custom drawing: unlike
// ThemeButton, the checkbox deliberately keeps the platform's own
// indicator, which reads correctly in both themes. Focus stays off so
// no style draws a focus ring around the label.
CheckBox {
    focusPolicy: Qt.NoFocus
}
