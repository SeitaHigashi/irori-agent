pragma ComponentBehavior: Bound
import QtQuick

// The tree: what waits for the user on top, then Main and its threads, then the Sub Projects and theirs. A page of the panel, the left column
// of the bottom island.
Flickable {
  id: root
  required property var api
  readonly property var st: api.state
  readonly property var t: api.theme
  property bool narrow: false   // no delete time column
  signal picked()
  signal newProject()
  signal artifacts()
  property bool withArtifacts: false   // only where the list has a view to open
  property bool all: false       // Main's threads past the first five, so Projects stay in reach
  function ink(a) { return t.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  clip: true
  contentHeight: tree.implicitHeight
  boundsBehavior: Flickable.StopAtBounds

  readonly property var waiting: (st?.chats ?? []).filter(c => c.approvals.length)
  function threadsOf(id) { return (st?.threads ?? []).filter(t => (t.project ?? "") === id && !st.trashed.includes(t.id)); }

  // irori's hover / press layer (and tooltip) on the MouseArea this sits in, where this irori has it.
  component Fb: Item {
    property var tip
    property var accent
    Component.onCompleted: if (root.api?.feedback) root.api.feedback(parent, { tip, accent })
  }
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
    property int indent: 0
    signal clicked()
    signal removed()
    width: tree.width; height: 40; radius: root.t.radiusSm ?? 8
    color: selected ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.14) : (lm.containsMouse && !root.api?.feedback) ? root.ink(0.06) : "transparent"
    MouseArea { id: lm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ln.clicked()
      Fb {} }   // allow-raw: tree row
    Text { x: 10 + ln.indent; anchors.verticalCenter: parent.verticalCenter; width: parent.width - 10 - ln.indent - stt.width - (ln.deletable ? 44 : 12); elide: Text.ElideRight
      textFormat: Text.PlainText; text: ln.label; font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: ln.strong ? Font.DemiBold : Font.Normal; color: root.t.fg }
    Text { id: stt; anchors.right: parent.right; anchors.rightMargin: ln.deletable ? 38 : 10; anchors.verticalCenter: parent.verticalCenter
      text: ln.state_; font.family: root.t.font; font.pixelSize: root.t.textXs
      color: ln.state_ === "Waiting for you" || ln.state_ === "Working" ? root.t.accent : ln.state_ === "Failed" ? (root.t.danger ?? "#B03A2E") : root.t.fgDim }
    Rectangle {   // delete
      visible: ln.deletable
      anchors.right: parent.right; anchors.rightMargin: 6; anchors.verticalCenter: parent.verticalCenter
      width: 26; height: 26; radius: root.t.radiusSm ?? 8
      color: (dm.containsMouse && !root.api?.feedback) ? root.ink(0.09) : root.ink(0.05)
      Text { anchors.centerIn: parent; text: String.fromCodePoint(0xF01B4); font.family: root.t.mono; font.pixelSize: root.t.iconSm; color: root.t.fg }
      MouseArea { id: dm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ln.removed()
        Fb { tip: "Delete thread" } }   // allow-raw: row action
    }
  }

  component ThreadLine: Line {
    required property var modelData
    label: modelData.title || "(untitled)"
    state_: root.st.stateOf(modelData.id)
    strong: modelData.unread
    selected: root.st.current?.conversation === modelData.id
    deletable: true
    onClicked: { root.st.openThread(modelData.id); root.picked(); }
    onRemoved: root.st.trash(modelData.id)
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
        onClicked: { if (modelData.isMain) root.st.openMain(); else if (modelData.isProject) root.st.openProject(modelData.conversation); else root.st.openThread(modelData.conversation); root.picked(); }
      }
    }
    Line {
      label: "Main"
      selected: !root.st?.current && !root.st?.project
      state_: root.st?.main?.busy ? "Working" : ""
      strong: root.st?.main?.unread ?? false
      onClicked: { root.st.openMain(); root.picked(); }
    }
    Head { text: "THREADS" }
    Text { visible: root.threadsOf("").length === 0; width: parent.width; leftPadding: 10; wrapMode: Text.Wrap
      font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fgDim
      text: "No threads yet. Ask Main for something longer, or start one with +." + ((root.st?.historyDays ?? 0) > 0 ? " Threads older than " + root.st.historyDays + " days are deleted." : "") }
    Repeater {
      model: root.all ? root.threadsOf("") : root.threadsOf("").slice(0, 5)
      delegate: ThreadLine {}
    }
    Line {
      visible: root.threadsOf("").length > 5
      label: root.all ? "Show fewer ▾" : (root.threadsOf("").length - 5) + " more ▸"
      onClicked: root.all = !root.all
    }
    Line {
      visible: root.withArtifacts
      label: "Artifacts ▸"
      onClicked: root.artifacts()
    }
    Item {
      width: parent.width; height: ph.implicitHeight
      Head { id: ph; text: "PROJECTS" }
      Text { anchors.right: parent.right; anchors.rightMargin: 10; anchors.bottom: parent.bottom; anchors.bottomMargin: 2
        text: "+ New"; font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; color: root.t.accent
        MouseArea { anchors.fill: parent; anchors.margins: -6; cursorShape: Qt.PointingHandCursor; onClicked: { root.st.openMain(); root.st.draftProject = true; root.newProject(); }
          Fb {} } }   // allow-raw: inline link
    }
    Repeater {
      model: root.st?.projects ?? []
      delegate: Column {
        id: pj
        required property var modelData
        readonly property bool open: root.st.project?.conversation === modelData.id
        width: tree.width
        spacing: 2
        Line {
          label: (pj.open ? "▾ " : "▸ ") + pj.modelData.name
          state_: root.st.stateOf(pj.modelData.id) === "Done" ? "" : root.st.stateOf(pj.modelData.id)
          strong: pj.modelData.unread || root.threadsOf(pj.modelData.id).some(t => t.unread)
          selected: pj.open && !root.st.current
          onClicked: { root.st.openProject(pj.modelData.id); root.picked(); }
        }
        Repeater {
          model: pj.open ? root.threadsOf(pj.modelData.id) : []
          delegate: ThreadLine { indent: 16 }
        }
      }
    }
  }
}
