pragma ComponentBehavior: Bound
import QtQuick

// The list of past chats: a page of the panel, the left column of the bottom island. A click opens a chat.
Flickable {
  id: root
  required property var api
  readonly property var st: api.state
  readonly property var t: api.theme
  property bool narrow: false   // titles only, no dates
  signal picked()
  function ink(a) { return t.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  clip: true
  contentHeight: hist.implicitHeight
  boundsBehavior: Flickable.StopAtBounds
  Column {
    id: hist
    width: root.width
    spacing: 2
    Text { visible: (root.st?.history.length ?? 0) === 0; width: parent.width; wrapMode: Text.Wrap
      font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fgDim
      text: "No chats yet." + ((root.st?.historyDays ?? 0) > 0 ? " Chats older than " + root.st.historyDays + " days are deleted." : "") }
    Repeater {
      model: root.st?.history ?? []
      delegate: Rectangle {
        id: hr
        required property var modelData
        width: hist.width; height: 40; radius: 8
        color: hm.containsMouse ? root.ink(0.06) : "transparent"
        MouseArea { id: hm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
          onClicked: { root.st.open(hr.modelData.id); root.picked(); } }
        Text { x: 10; anchors.verticalCenter: parent.verticalCenter; width: parent.width - (root.narrow ? 50 : 120); elide: Text.ElideRight
          textFormat: Text.PlainText; text: hr.modelData.title || "(untitled)"; font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg }
        Text { visible: !root.narrow; anchors.right: del.left; anchors.rightMargin: 8; anchors.verticalCenter: parent.verticalCenter
          text: Qt.formatDateTime(new Date(hr.modelData.updated_at), "M/d H:mm"); font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
        Rectangle {   // delete
          id: del
          anchors.right: parent.right; anchors.rightMargin: 6; anchors.verticalCenter: parent.verticalCenter
          width: 26; height: 26; radius: 8
          color: dm.containsMouse ? root.ink(0.09) : root.ink(0.05)
          Text { anchors.centerIn: parent; text: String.fromCodePoint(0xF01B4); font.family: root.t.mono; font.pixelSize: root.t.iconSm; color: root.t.fg }
          MouseArea { id: dm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: root.st.remove(hr.modelData.id) }
        }
      }
    }
  }
}
