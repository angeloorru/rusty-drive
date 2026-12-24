import QtQuick

// Text the user can select and copy: a Text for layout plus an
// invisible read-only TextEdit overlay that captures the mouse
// selection. Shared by every view; pass the palette-derived theme in.
Item {
    id: sel

    required property var theme

    width: parent.width
    implicitHeight: label.implicitHeight
    implicitWidth: label.implicitWidth
    property alias text: label.text
    property alias color: label.color
    property alias font: label.font
    property alias horizontalAlignment: label.horizontalAlignment

    Text {
        id: label
        anchors.fill: parent
        width: parent.width
        wrapMode: Text.WordWrap
        color: theme.muted
        // Hidden while a selection is active: the editor renders the
        // text itself then, so the label's glyphs do not show through
        // the translucent selection highlight and look doubled.
        visible: editor.selectedText.length === 0
    }
    TextEdit {
        id: editor
        anchors.fill: parent
        readOnly: true
        selectByMouse: true
        persistentSelection: true
        textFormat: TextEdit.PlainText
        wrapMode: TextEdit.Wrap
        text: label.text
        font: label.font
        // Transparent while the label renders the text; opaque during
        // a selection so the text stays readable outside the highlight.
        color: editor.selectedText.length === 0 ? "transparent" : label.color
        // Match the label's alignment so the text does not jump when
        // the editor takes over rendering during a selection.
        horizontalAlignment: label.horizontalAlignment
        // Theme-tuned selection colors, shared by every view.
        selectionColor: theme.selectionBg
        selectedTextColor: theme.selectionText
        activeFocusOnPress: false
    }
    // The overlay never takes focus, so the standard copy shortcut
    // would never reach it: handle it here instead. Enabled only
    // while this instance holds a selection, so exactly the selected
    // text ends up on the clipboard.
    Shortcut {
        sequence: StandardKey.Copy
        enabled: editor.selectedText.length > 0
        onActivated: editor.copy()
    }
}