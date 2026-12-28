import QtQuick

// The chat in irori's bottom island (a `sheet` part): the tree on the left, Main or the opened project in
// the middle, the opened thread (or the project's own page) on the right (a narrow island shows one of the two). Conversations and unsent questions live in
// State, so moving here from the panel loses nothing.
Item {
  id: root
  required property var api
  readonly property var st: api.state
  Component.onCompleted: if (st) { st.stages++; st.loadThreads(); }
  Component.onDestruction: if (st) st.stages--

  History {
    id: tree
    visible: root.width >= 800
    api: root.api
    narrow: true
    x: 20; y: 8
    width: 220
    height: root.height - 28
  }
  readonly property real from: tree.visible ? tree.x + tree.width + 24 : 20
  readonly property bool info: !st?.current && (!!st?.project || !!st?.draftProject)
  readonly property bool split: root.width - from >= 900 && (!!st?.current || info)
  readonly property real column: split ? (root.width - from - 44) / 2 : Math.min(760, root.width - from - 20)

  component Pane: Flickable {   // the settings can be taller than the half size
    property alias panel: chat.pane
    y: 8
    width: root.column
    height: root.height - 28
    contentHeight: chat.height
    interactive: contentHeight > height
    boundsBehavior: Flickable.StopAtBounds
    clip: true
    Panel {
      id: chat
      api: root.api
      width: parent.width
      stageH: root.height - 28
    }
  }
  Pane {
    panel: root.split ? "main" : ""
    x: root.split ? root.from : root.from + Math.max(0, (root.width - root.from - 20 - width) / 2)
  }
  Loader {
    active: root.split && !root.info
    visible: active
    x: root.from + root.column + 24
    sourceComponent: Pane { panel: "thread" }
  }
  Loader {
    active: root.split && root.info
    visible: active
    x: root.from + root.column + 24
    y: 8
    width: root.column
    height: root.height - 28
    sourceComponent: ProjectInfo { api: root.api }
  }
}
