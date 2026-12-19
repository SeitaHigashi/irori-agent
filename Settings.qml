pragma ComponentBehavior: Bound
import QtQuick

// The AI panel's settings page (the gear). Text rows save on Enter or when the field loses focus.
// The API key is optional (local llama.cpp needs none) and goes to the Secret Service, per base URL.
Column {
  id: root
  property var api
  readonly property var st: api?.state
  readonly property var t: api?.theme
  function ink(a) { return t?.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  width: parent?.width ?? 440
  spacing: 4
  visible: !!api

  component Label: Column {
    property string title
    property string note
    width: 170
    spacing: 2
    Text { text: parent.title; font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: Font.Medium; color: root.t.fg }
    Text { visible: !!parent.note; width: parent.width; wrapMode: Text.Wrap; text: parent.note
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
  }
  component Small2: Text {
    width: root.width; wrapMode: Text.Wrap; bottomPadding: 4
    font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim
  }
  component Btn: Rectangle {
    id: bt
    property string text
    property bool primary: false
    signal clicked()
    width: 70; height: 26; radius: 7
    opacity: enabled ? 1 : 0.45
    color: primary && enabled ? root.t.accent : bma.containsMouse && enabled ? root.ink(0.1) : root.ink(0.06)
    Text { anchors.centerIn: parent; text: bt.text; font.family: root.t.font; font.pixelSize: root.t.textXs
      color: bt.primary && bt.enabled ? (root.t.onAccent ?? "white") : root.t.fg }
    MouseArea { id: bma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: if (bt.enabled) bt.clicked() }
  }
  component FieldRow: Row {
    id: fr
    property string title
    property string note
    property string key
    property string value
    property bool secret: false
    property bool mono: true
    signal saved(string v)
    width: root.width
    height: Math.max(48, lab.implicitHeight + 12)
    spacing: 10
    Label { id: lab; title: fr.title; note: fr.note; anchors.verticalCenter: parent.verticalCenter }
    Rectangle {
      anchors.verticalCenter: parent.verticalCenter
      width: fr.width - 180; height: 30; radius: 8
      color: root.t.card ?? "white"
      border.color: ti.activeFocus ? root.t.accent : root.ink(0.12)
      TextInput {   // allow-raw: settings field inside a plugin (irori's Field is not exported to plugins)
        id: ti
        x: 10; width: parent.width - 20; anchors.verticalCenter: parent.verticalCenter
        clip: true
        text: fr.value
        echoMode: fr.secret ? TextInput.Password : TextInput.Normal
        font.family: fr.mono ? root.t.mono : root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg
        selectByMouse: true
        onAccepted: commit()
        onActiveFocusChanged: if (!activeFocus) commit()
        Keys.onEscapePressed: e => { text = fr.value; focus = false; e.accepted = true; }
        function commit() {
          if (fr.secret) { if (text) { fr.saved(text); text = ""; } return; }
          if (text !== fr.value) fr.saved(text);
        }
      }
    }
  }
  component Seg: Row {
    id: sg
    property var options: []
    property var value
    signal picked(var v)
    spacing: 3
    Repeater {
      model: sg.options
      delegate: Rectangle {
        required property var modelData
        width: sl.implicitWidth + 20; height: 26; radius: 7
        color: modelData.v === sg.value ? (root.t.card ?? "white") : root.ink(0.05)
        Text { id: sl; anchors.centerIn: parent; text: parent.modelData.l; font.family: root.t.font; font.pixelSize: root.t.textXs
          font.weight: parent.modelData.v === sg.value ? Font.DemiBold : Font.Normal; color: root.t.fg }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: sg.picked(parent.modelData.v) }
      }
    }
  }
  component Section: Text {
    topPadding: 10
    font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; font.letterSpacing: 0.6
    color: root.t.fgDim
  }

  Section { text: "Profiles" }
  Small2 { text: "An endpoint and its models. Switch with the chip under the input or Ctrl+P." }
  Repeater {
    model: root.st?.profiles ?? []
    Rectangle {
      id: pr
      required property var modelData
      readonly property bool sel: modelData.name === root.st.editing.name
      readonly property bool cur: modelData.name === root.st.profileName
      width: root.width; height: 34; radius: 8
      color: sel ? (root.t.card ?? "white") : pra.containsMouse ? root.ink(0.04) : "transparent"
      border.color: sel ? root.ink(0.12) : "transparent"
      Rectangle { x: 10; anchors.verticalCenter: parent.verticalCenter; width: 6; height: 6; radius: 3
        visible: pr.cur; color: root.t.accent }
      Text { x: 24; anchors.verticalCenter: parent.verticalCenter; width: 180; elide: Text.ElideRight; text: pr.modelData.name
        font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: pr.cur ? Font.DemiBold : Font.Normal; color: root.t.fg }
      Text { x: 210; anchors.verticalCenter: parent.verticalCenter; width: parent.width - 220; elide: Text.ElideRight
        text: (pr.modelData.model ?? "") + " · " + String(pr.modelData.baseUrl ?? "").replace(/^https?:\/\//, "")
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
      MouseArea { id: pra; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
        onClicked: root.st.editName = pr.modelData.name }
    }
  }
  Row {
    width: root.width; height: 34; spacing: 6
    Btn { text: "+ Add"; onClicked: root.st.addProfile() }
    Btn { text: "Duplicate"; onClicked: root.st.duplicateProfile() }
    Btn { text: "Delete"; enabled: (root.st?.profiles.length ?? 0) > 1; onClicked: root.st.removeProfile() }
    Item { width: root.width - 3 * 70 - 90 - 4 * 6; height: 1 }
    Btn { width: 90; text: root.st?.editing.name === root.st?.profileName ? "In use" : "Use this"; primary: true
      enabled: root.st?.editing.name !== root.st?.profileName; onClicked: root.st.useProfile(root.st.editing.name) }
  }
  FieldRow { title: "Name"; mono: false; value: root.st?.editing.name ?? ""; onSaved: v => root.st.setProfileField("name", v) }
  FieldRow { title: "Base URL"; note: "OpenAI-compatible"; value: root.st?.editing.baseUrl ?? ""; onSaved: v => root.st.setProfileField("baseUrl", v.trim()) }
  FieldRow { title: "API key"; note: "Optional. Saved in the keyring (for this URL)"; secret: true; onSaved: v => root.st.saveKey(v) }
  Row {
    width: root.width; height: 40; spacing: 10
    Label { title: "Status"; anchors.verticalCenter: parent.verticalCenter }
    Text { anchors.verticalCenter: parent.verticalCenter; width: root.width - 260; elide: Text.ElideRight
      text: root.st?.status || "Checks /models only when pressed"; font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
    Btn { anchors.verticalCenter: parent.verticalCenter; text: "Check"; onClicked: root.st.check() }
  }
  FieldRow { title: "Model"; note: "Text-only chats"; value: root.st?.editing.model ?? ""; onSaved: v => root.st.setProfileField("model", v.trim()) }
  FieldRow { title: "Vision model"; note: "With images. Empty: same model. A switch slows the first reply"; value: root.st?.editing.visionModel ?? ""; onSaved: v => root.st.setProfileField("visionModel", v.trim()) }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Reasoning effort"; note: "reasoning_effort"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.editing.effort ?? "low"
      options: [{ l: "Off", v: "" }, { l: "low", v: "low" }, { l: "medium", v: "medium" }, { l: "high", v: "high" }]
      onPicked: v => root.st.setProfileField("effort", v) }
  }

  Section { text: "Screen" }
  Row {
    width: root.width; height: 48; spacing: 10
    Label { title: "Let the AI see the screen"; note: "It takes a screenshot when it decides to (up to 3 per turn)"; width: root.width - 60; anchors.verticalCenter: parent.verticalCenter }
    Rectangle {
      readonly property bool on: root.st?.look ?? true
      anchors.verticalCenter: parent.verticalCenter
      width: 40; height: 24; radius: 12
      color: on ? root.t.accent : root.ink(0.18)
      Rectangle { y: 3; x: parent.on ? 19 : 3; width: 18; height: 18; radius: 9; color: "white" }
      MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.api.set("look", !parent.on) }
    }
  }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Image long edge"; note: "Smaller is faster and uses less context"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.imageEdge ?? 1280
      options: [{ l: "768", v: 768 }, { l: "1280", v: 1280 }, { l: "1920", v: 1920 }]
      onPicked: v => root.api.set("imageEdge", v) }
  }

  Section { text: "Tools" }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Tool calling"; note: "Auto switches to code past the budget below"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.toolMode ?? "auto"
      options: [{ l: "Each", v: "each" }, { l: "Code", v: "code" }, { l: "Auto", v: "auto" }]
      onPicked: v => root.api.set("toolMode", v) }
  }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "irori tool budget"; note: "Past it, only tools matching the question are sent; the rest via tool_search (tokens)"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.toolBudget ?? 1500
      options: [{ l: "500", v: 500 }, { l: "1500", v: 1500 }, { l: "4000", v: 4000 }, { l: "All", v: 1000000 }]
      onPicked: v => root.api.set("toolBudget", v) }
  }

  Section { text: "Display" }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Text size"; note: "Chat text, one of irori's type-scale steps"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.textSize ?? "textSm"
      options: [{ l: "Normal " + root.t.textSm, v: "textSm" }, { l: "Medium " + root.t.textMd, v: "textMd" },
                { l: "Large " + root.t.textLg, v: "textLg" }, { l: "Huge " + root.t.textXl, v: "textXl" }]
      onPicked: v => root.api.set("textSize", v) }
  }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Text reveal"; note: "Reply text appears as if typed, even from servers that send it at once"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.textMode ?? "char"
      options: [{ l: "By char", v: "char" }, { l: "By line", v: "line" }, { l: "As received", v: "raw" }]
      onPicked: v => root.api.set("textMode", v) }
  }

  Section { text: "Chats" }
  FieldRow { title: "Extra instructions"; note: "Added to the system prompt"; mono: false; value: root.st?.system ?? ""; onSaved: v => root.api.set("system", v) }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Keep history"; note: "Older chats are deleted when the history opens"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.historyDays ?? 30
      options: [{ l: "7 days", v: 7 }, { l: "30 days", v: 30 }, { l: "Forever", v: 0 }]
      onPicked: v => root.api.set("historyDays", v) }
  }
}
