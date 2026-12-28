pragma ComponentBehavior: Bound
import QtQuick

// The tree: what waits for the user on top, then Main and its threads. A page of the panel, the left column
// of the bottom island.
Flickable {
  id: root
  required property var api
  readonly property var st: api.state
  readonly property var t: api.theme
  property bool narrow: false   // no delete time column
  signal picked()
  function ink(a) { return t.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  clip: true
  contentHeight: tree.implicitHeight
  boundsBehavior: Flickable.StopAtBounds

  readonly property var waiting: (st?.chats ?? []).filter(c => c.approvals.length)

  component Head: Text {
    font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; color: root.t.fgDim
    leftPadding: 10; topPadding: 8; bottomPadding: 2
  }
  component Line: Rectangle {
    id: ln
    property string label
    property string state_
    property bool strong: false
    property bool selected: false
    property bool deletable: false
    signal clicked()
    signal removed()
    width: tree.width; height: 40; radius: 8
    color: selected ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.14) : lm.containsMouse ? root.ink(0.06) : "transparent"
    MouseArea { id: lm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ln.clicked() }   // allow-raw: tree row
    Text { x: 10; anchors.verticalCenter: parent.verticalCenter; width: parent.width - 10 - stt.width - (ln.deletable ? 44 : 12); elide: Text.ElideRight
      textFormat: Text.PlainText; text: ln.label; font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: ln.strong ? Font.DemiBold : Font.Normal; color: root.t.fg }
    Text { id: stt; anchors.right: parent.right; anchors.rightMargin: ln.deletable ? 38 : 10; anchors.verticalCenter: parent.verticalCenter
      text: ln.state_; font.family: root.t.font; font.pixelSize: root.t.textXs
      color: ln.state_ === "Waiting for you" || ln.state_ === "Working" ? root.t.accent : ln.state_ === "Failed" ? (root.t.danger ?? "#B03A2E") : root.t.fgDim }
    Rectangle {   // delete
      visible: ln.deletable
      anchors.right: parent.right; anchors.rightMargin: 6; anchors.verticalCenter: parent.verticalCenter
      width: 26; height: 26; radius: 8
      color: dm.containsMouse ? root.ink(0.09) : root.ink(0.05)
      Text { anchors.centerIn: parent; text: String.fromCodePoint(0xF01B4); font.family: root.t.mono; font.pixelSize: root.t.iconSm; color: root.t.fg }
      MouseArea { id: dm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ln.removed() }   // allow-raw: row action
    }
  }

  Column {
    id: tree
    width: root.width
    spacing: 2
    Head { visible: root.waiting.length > 0; text: "WAITING FOR YOU" }
    Repeater {
      model: root.waiting
      delegate: Line {
        required property var modelData
        label: modelData.title()
        state_: "Waiting for you"
        strong: true
        onClicked: { if (modelData.isMain) root.st.openMain(); else root.st.openThread(modelData.conversation); root.picked(); }
      }
    }
    Line {
      label: "Main"
      selected: !root.st?.current
      state_: root.st?.main?.busy ? "Working" : ""
      strong: root.st?.main?.unread ?? false
      onClicked: { root.st.openMain(); root.picked(); }
    }
    Head { text: "THREADS" }
    Text { visible: (root.st?.threads.length ?? 0) === 0; width: parent.width; leftPadding: 10; wrapMode: Text.Wrap
      font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fgDim
      text: "No threads yet. Ask Main for something longer, or start one with +." + ((root.st?.historyDays ?? 0) > 0 ? " Threads older than " + root.st.historyDays + " days are deleted." : "") }
    Repeater {
      model: root.st?.threads ?? []
      delegate: Line {
        required property var modelData
        label: modelData.title || "(untitled)"
        state_: root.st.stateOf(modelData.id)
        strong: modelData.unread
        selected: root.st.current?.conversation === modelData.id
        deletable: true
        onClicked: { root.st.openThread(modelData.id); root.picked(); }
        onRemoved: root.st.remove(modelData.id)
      }
    }
  }
}
