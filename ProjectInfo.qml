pragma ComponentBehavior: Bound
import QtQuick

// A Sub Project's folder, instructions and memories, and the form that creates or edits one. The right
// column of the bottom island, a view of the panel.
Flickable {
  id: root
  required property var api
  readonly property var st: api.state
  readonly property var t: api.theme
  signal done()
  function ink(a) { return t.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  clip: true
  contentHeight: col.implicitHeight
  boundsBehavior: Flickable.StopAtBounds

  readonly property string id_: st?.draftProject ? "" : st?.project?.conversation ?? ""
  readonly property var record: st?.projects.find(p => p.id === id_) ?? null
  property bool editing: false
  property bool sure: false      // Archive asks twice
  readonly property bool form: editing || id_ === ""
  function fill() {
    name.text = record?.name ?? ""; folder.text = record?.folder ?? "~"; instructions.text = record?.instructions ?? "";
  }
  function reset() {
    editing = false; sure = false; fill();
    if (id_) st.loadMemories(id_);
    grab();
  }
  function grab() { if (visible && form) name.grab(); }
  onVisibleChanged: { sure = false; grab(); }
  onFormChanged: grab()
  onId_Changed: reset()
  Component.onCompleted: reset()
  function save() {
    if (!name.text.trim()) return;
    st.saveProject(id_, name.text.trim(), folder.text.trim(), instructions.text);
    editing = false;
    done();
  }

  // irori's hover / press layer (and tooltip) on the MouseArea this sits in, where this irori has it.
  component Fb: Item {
    property var tip
    property var accent
    Component.onCompleted: if (root.api?.feedback) root.api.feedback(parent, { tip, accent })
  }
  component Label: Text {
    font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; color: root.t.fgDim
  }
  component Value: Text {
    width: col.width; wrapMode: Text.Wrap; textFormat: Text.PlainText
    font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg
  }
  component Input: Rectangle {
    id: box
    property alias text: edit.text
    property bool tall: false
    function grab() { edit.forceActiveFocus(); }
    width: col.width; radius: root.t.radiusSm ?? 8
    height: Math.max(tall ? 96 : 32, edit.contentHeight + 14)
    color: root.t.card ?? "white"
    border.color: edit.activeFocus ? root.t.accent : root.t.control ?? root.ink(0.12)
    TextEdit {   // allow-raw: form field (plugins can't use irori's Field)
      id: edit
      x: 10; y: 7; width: parent.width - 20; height: parent.height - 14
      wrapMode: TextEdit.Wrap; selectByMouse: true; activeFocusOnTab: true
      Keys.onTabPressed: edit.nextItemInFocusChain().forceActiveFocus()
      font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg
      Keys.onReturnPressed: e => { if (box.tall) e.accepted = false; else root.save(); }
    }
  }
  component Act: Rectangle {
    id: b
    property string label
    property bool primary: false
    signal clicked()
    width: bl.implicitWidth + 24; height: 30; radius: root.t.radiusSm ?? 9
    color: primary ? root.t.accent : (bm.containsMouse && !root.api?.feedback) ? root.ink(0.09) : root.ink(0.06)
    Text { id: bl; anchors.centerIn: parent; text: b.label; font.family: root.t.font; font.pixelSize: root.t.textSm
      color: b.primary ? root.t.onAccent : root.t.fg }
    MouseArea { id: bm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: b.clicked()
      Fb {} }   // allow-raw: button
  }

  Column {
    id: col
    width: root.width
    spacing: 8
    Value { text: root.id_ ? "Project" : "New project"; font.pixelSize: root.t.textMd; font.weight: Font.DemiBold }
    Label { visible: root.form; text: "NAME" }
    Input { id: name; visible: root.form }
    Label { text: "FOLDER" }
    Input { id: folder; visible: root.form }
    Value { visible: !root.form; text: root.record?.folder ?? "~" }
    Label { text: "INSTRUCTIONS" }
    Input { id: instructions; visible: root.form; tall: true }
    Value { visible: !root.form; text: root.record?.instructions || "None. The folder's AGENTS.md is read too." }
    Label { visible: !root.form; text: "MEMORY · ONLY IN THIS PROJECT" }
    Repeater {
      model: root.form ? [] : root.st?.memories ?? []
      delegate: Value { required property string modelData; text: "• " + modelData }
    }
    Value { visible: !root.form; color: root.t.fgDim
      text: ((root.st?.memories.length ?? 0) ? "" : "Nothing saved yet. ") + "Memories of Main are used here too." }
    Row {
      spacing: 8
      Act { visible: root.form; primary: true; label: root.id_ ? "Save" : "Create"; onClicked: root.save() }
      Act { visible: root.form; label: "Cancel"; onClicked: { if (root.id_) { root.editing = false; root.fill(); } else root.st.draftProject = false; root.done(); } }
      Act { visible: !root.form; label: "Edit"; onClicked: { root.fill(); root.editing = true; } }
      Act { visible: !root.form; label: root.sure ? "Really archive?" : "Archive project"
        onClicked: { if (!root.sure) { root.sure = true; return; } root.st.archiveProject(root.id_); root.done(); } }
    }
  }
}
