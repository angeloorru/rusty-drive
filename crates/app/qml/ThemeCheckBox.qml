import QtQuick
import QtQuick.Controls

// Checkbox drawn natively by the active style. The name is a
// convention marker, not a promise of custom drawing: unlike
// ThemeButton, the checkbox deliberately keeps the platform's own
// indicator, which reads correctly in both themes. TabFocus keeps it
// keyboard-reachable while a mouse click takes no focus, so no style
// draws a focus ring around the label after a click.
CheckBox {
    focusPolicy: Qt.TabFocus
}
