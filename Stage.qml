import QtQuick

// The chat in irori's bottom island (a `sheet` part): past chats on the left, the panel's chat in a column of at
// most 760px. The conversation and the unsent question live in State, so moving here from the panel loses nothing.
Item {
  id: root
  required property var api
  readonly property var st: api.state
  Component.onCompleted: if (st) { st.stages++; st.loadHistory(); }
  Component.onDestruction: if (st) st.stages--
  // A finished turn may have added a chat or changed the order.
  Connections { target: root.st; function onBusyChanged() { if (!root.st.busy) root.st.loadHistory(); } }

  History {
    id: past
    visible: root.width >= 800
    api: root.api
    narrow: true
    x: 20; y: 8
    width: 220
    height: root.height - 28
  }
  Flickable {   // the settings can be taller than the half size
    readonly property real from: past.visible ? past.x + past.width + 24 : 20
    x: from + Math.max(0, (root.width - from - 20 - width) / 2)
    y: 8
    width: Math.min(760, root.width - from - 20)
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
}
