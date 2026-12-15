import QtQuick

// Right island: a sparkle. Accent while a turn runs, a dot when an answer arrived while the panel
// was closed. A click opens the Chat panel (plugin.json "panel").
Item {
  id: root
  required property var api
  readonly property var st: api.state
  implicitWidth: api.vertical ? 32 : 28
  implicitHeight: 28

  Rectangle {
    anchors.fill: parent
    radius: 9
    color: root.api.panelOpen ? root.api.theme.accent : "transparent"
  }
  Text {
    anchors.centerIn: parent
    text: String.fromCodePoint(0xF0674)   // nf-md-creation (sparkles)
    font.family: root.api.theme.mono
    font.pixelSize: root.api.theme.iconMd
    color: root.api.panelOpen ? root.api.theme.onAccent : (root.st?.busy ?? false) ? root.api.theme.accent : root.api.theme.fg
  }
  Rectangle {
    visible: (root.st?.unread ?? false) && !root.api.panelOpen
    width: 6; height: 6; radius: 3
    anchors { right: parent.right; top: parent.top; margins: 4 }
    color: root.api.theme.accent
  }
}
