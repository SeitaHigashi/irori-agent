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
  component JItem: Rectangle {
    id: ji
    property string label
    property string sub
    property bool chosen
    signal picked()
    width: parent?.width ?? 0; height: 26; radius: 6
    color: chosen ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.12) : jia.containsMouse ? root.ink(0.05) : "transparent"
    Text { x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; elide: Text.ElideRight
      text: (ji.chosen ? "✓ " : "") + ji.label + (ji.sub ? "  · " + ji.sub : "")
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
    MouseArea { id: jia; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ji.picked() }
  }
  component Section: Text {
    topPadding: 10
    font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; font.letterSpacing: 0.6
    color: root.t.fgDim
  }

  Section { text: "Providers" }
  Small2 { text: "An endpoint and its key. Switch the models you want on below; the chat lists them all, flat (chip under the input, Ctrl+P)." }
  Flow {
    width: root.width; spacing: 6
    Repeater {
      model: root.st?.providers ?? []
      Rectangle {
        id: pv
        required property var modelData
        readonly property bool sel: modelData.name === root.st.editing.name
        width: pvt.implicitWidth + 24; height: 28; radius: 8
        color: sel ? (root.t.card ?? "white") : pva.containsMouse ? root.ink(0.06) : root.ink(0.03)
        border.color: sel ? root.ink(0.14) : "transparent"
        Text { id: pvt; anchors.centerIn: parent; text: pv.modelData.name
          font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: pv.sel ? Font.DemiBold : Font.Normal; color: root.t.fg }
        MouseArea { id: pva; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
          onClicked: { root.st.editName = pv.modelData.name; root.st.status = ""; } }
      }
    }
    Btn { width: 40; text: "+"; onClicked: root.st.addProvider() }
  }
  FieldRow { title: "Name"; mono: false; value: root.st?.editing.name ?? ""; onSaved: v => root.st.setProviderField("name", v) }
  FieldRow { title: "Base URL"; note: "OpenAI-compatible"; value: root.st?.editing.baseUrl ?? ""; onSaved: v => root.st.setProviderField("baseUrl", v.trim()) }
  FieldRow { title: "API key"; note: "Optional. Saved in the keyring (for this URL)"; secret: true; onSaved: v => root.st.saveKey(v) }
  FieldRow { title: "Vision model"; note: "Used when a turn has images. Empty: the chosen model"; value: root.st?.editing.visionModel ?? ""; onSaved: v => root.st.setProviderField("visionModel", v.trim()) }
  FieldRow { title: "Decision models"; note: "Ids for the auto-approval judge, space separated. Fetch list finds them where the server says (OpenRouter, llama-swap)"
    value: (root.st?.editing.decision ?? []).join(" ")
    onSaved: v => root.st.setProviderField("decision", v.split(/[\s,]+/).filter(w => w)) }
  Row {
    width: root.width; height: 34; spacing: 6
    Btn { anchors.verticalCenter: parent.verticalCenter; width: 90; text: "Fetch list"; onClicked: root.st.check() }
    Btn { anchors.verticalCenter: parent.verticalCenter; text: "Delete"; enabled: (root.st?.providers.length ?? 0) > 1
      onClicked: root.st.removeProvider() }
  }
  Small2 { text: root.st?.status || "Fetch list reads the provider's /models (with its saved key)" }

  // ---- the provider's models: fetched list + switched-on ones, searchable ----
  property string modelQuery: ""
  property bool onOnly: false
  readonly property var rows: root.st ? root.st.modelRows(modelQuery, onOnly) : []
  readonly property int shownMax: 60   // a long list (OpenRouter has hundreds) only draws the first rows
  Row {
    width: root.width; height: 34; spacing: 8
    Text { anchors.verticalCenter: parent.verticalCenter; width: root.width - 90 - 8
      text: "Models  " + (root.st?.editing.models?.length ?? 0) + " on" + ((root.st?.catalogs[root.st.editing.name]?.length ?? 0)
            ? " / " + root.st.catalogs[root.st.editing.name].length : "")
      font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: Font.DemiBold; color: root.t.fg }
    Btn { anchors.verticalCenter: parent.verticalCenter; width: 90; text: "On only"; primary: root.onOnly; onClicked: root.onOnly = !root.onOnly }
  }
  Rectangle {
    width: root.width; height: 30; radius: 8
    color: root.t.card ?? "white"
    border.color: mq.activeFocus ? root.t.accent : root.ink(0.12)
    TextInput {   // allow-raw: search field inside a plugin (irori's Field is not exported to plugins)
      id: mq
      x: 10; width: parent.width - 20; anchors.verticalCenter: parent.verticalCenter
      clip: true
      font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fg
      onTextChanged: root.modelQuery = text
      Keys.onEscapePressed: e => { text = ""; focus = false; e.accepted = true; }
      onAccepted: if (text.trim() && root.rows.length === 0) { root.st.setModelOn(text, true); text = ""; }
      Text { visible: !mq.text; text: "Search models (Enter adds an id that is not listed)"; font: mq.font; color: root.t.fgDim }
    }
  }
  Repeater {
    model: root.rows.slice(0, root.shownMax)
    Item {
      id: mr
      required property string modelData
      readonly property bool on: root.st.isOn(modelData)
      readonly property string eff: (root.st.editing.models ?? []).find(m => m.id === modelData)?.effort ?? "low"
      width: root.width; height: 30
      Rectangle {   // switch
        id: sw
        anchors.verticalCenter: parent.verticalCenter
        width: 30; height: 18; radius: 9
        color: mr.on ? root.t.accent : root.ink(0.18)
        Rectangle { y: 2; x: mr.on ? 14 : 2; width: 14; height: 14; radius: 7; color: "white" }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.st.setModelOn(mr.modelData, !mr.on) }
      }
      Text { x: 40; anchors.verticalCenter: parent.verticalCenter; width: parent.width - 40 - 80; elide: Text.ElideMiddle
        text: mr.modelData; font.family: root.t.mono; font.pixelSize: root.t.textXs; color: mr.on ? root.t.fg : root.t.fgDim }
      Btn {   // reasoning effort: click to step through
        visible: mr.on && steps.length > 0
        anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; width: 74
        readonly property var steps: root.st.effortSteps(mr.modelData)   // from the provider's /models when it says
        text: (mr.eff || "effort off") + (steps.length > 1 ? " ▾" : "")
        onClicked: root.st.setModelEffort(mr.modelData, steps[(steps.indexOf(mr.eff) + 1) % steps.length])
      }
    }
  }
  Small2 {
    visible: root.rows.length > root.shownMax || root.rows.length === 0
    text: root.rows.length > root.shownMax ? (root.rows.length - root.shownMax) + " more: narrow the search"
        : root.modelQuery.trim() ? "No match. Enter adds \"" + root.modelQuery.trim() + "\" as a model id"
        : "No models yet: Fetch list, or type an id and press Enter"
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
  FieldRow { title: "Max steps"; note: "Model rounds per turn before it must wrap up (10-40)"; mono: false
    value: String(root.st?.maxSteps ?? 15)
    onSaved: v => { const n = parseInt(v); if (n) root.api.set("maxSteps", Math.max(10, Math.min(40, n))); } }

  Section { text: "Auto approval" }
  Row {
    width: root.width; height: Math.max(48, alab.implicitHeight + 12); spacing: 10
    Label { id: alab; title: "Auto-approve with a judge model"; note: "Calls that would ask go to the judge first. Locking, power and shell writes always ask"; width: root.width - 60; anchors.verticalCenter: parent.verticalCenter }
    Rectangle {
      readonly property bool on: root.st?.autoApprove ?? false
      anchors.verticalCenter: parent.verticalCenter
      width: 40; height: 24; radius: 12
      color: on ? root.t.accent : root.ink(0.18)
      Rectangle { y: 3; x: parent.on ? 19 : 3; width: 18; height: 18; radius: 9; color: "white" }
      MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.st.setAutoApprove(!parent.on) }
    }
  }
  Row {
    id: jrow
    property bool open: false
    width: root.width; height: Math.max(48, jlab.implicitHeight + 12); spacing: 10
    Label { id: jlab; title: "Judge model"; note: "Decision models only (d1-2b, Jeff, TypeSafe Jev): Fetch list, or the provider Decision models row"; anchors.verticalCenter: parent.verticalCenter }
    Rectangle {
      anchors.verticalCenter: parent.verticalCenter
      width: Math.min(jt.implicitWidth + 20, root.width - 180); height: 26; radius: 7
      color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, jma.containsMouse || jrow.open ? 0.2 : 0.12)
      Text { id: jt; x: 10; width: parent.width - 20; anchors.verticalCenter: parent.verticalCenter; elide: Text.ElideRight
        text: (root.st?.judgeModel ? root.st.judgeModel.id + " · " + root.st.judgeModel.provider : "No decision model") + (jrow.open ? " ▴" : " ▾")
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
      MouseArea { id: jma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: { jrow.open = !jrow.open; jq.text = ""; } }
    }
  }
  Column {   // the judge model list: the decision models of all providers, with a filter
    id: jlist
    visible: jrow.open
    x: 180; width: root.width - 180
    spacing: 1
    readonly property var shown: {
      const w = jq.text.toLowerCase().split(/\s+/).filter(x => x);
      return (root.st?.judgeModels ?? []).filter(m => w.every(x => (m.id + " " + m.provider).toLowerCase().includes(x)));
    }
    Rectangle {
      width: jlist.width; height: 26; radius: 7
      color: root.t.card ?? "white"; border.color: jq.activeFocus ? root.t.accent : root.ink(0.12)
      TextInput {   // allow-raw: filter field inside a plugin (irori's Field is not exported to plugins)
        id: jq
        x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; clip: true
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg
        Text { visible: !jq.text; text: "Search models"; font: jq.font; color: root.t.fgDim }
      }
    }
    Repeater {
      model: jlist.shown
      delegate: JItem {
        required property var modelData
        label: modelData.id
        sub: modelData.provider
        chosen: root.st?.judgeModel?.provider === modelData.provider && root.st?.judgeModel?.id === modelData.id
        onPicked: { root.api.set("judgeModel", { provider: modelData.provider, id: modelData.id }); jrow.open = false; }
      }
    }
  }
  FieldRow {
    title: "Allow when safe ≥"; note: "Percent, 50-99"; mono: false
    value: String(root.st?.judgeThreshold ?? 70)
    onSaved: v => { const n = parseInt(v); if (n) root.api.set("judgeThreshold", Math.max(50, Math.min(99, n))); } }
  Row {
    width: root.width; height: 36; spacing: 10
    Label { title: "Test"; anchors.verticalCenter: parent.verticalCenter }
    Btn { text: "Check now"; width: 90; anchors.verticalCenter: parent.verticalCenter; onClicked: root.st.judgeCheck() }
    Text { anchors.verticalCenter: parent.verticalCenter; width: root.width - 290; elide: Text.ElideRight; text: root.st?.judgeStatus ?? ""
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
  }

  Section { text: "Shell" }
  Row {
    width: root.width; height: 48; spacing: 10
    Label { title: "Let the AI run commands"; note: "run_shell: joins with |, || and &&. Anything not listed below asks first"; width: root.width - 60; anchors.verticalCenter: parent.verticalCenter }
    Rectangle {
      readonly property bool on: root.st?.shell ?? true
      anchors.verticalCenter: parent.verticalCenter
      width: 40; height: 24; radius: 12
      color: on ? root.t.accent : root.ink(0.18)
      Rectangle { y: 3; x: parent.on ? 19 : 3; width: 18; height: 18; radius: 9; color: "white" }
      MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.api.set("shell", !parent.on) }
    }
  }
  FieldRow {
    visible: root.st?.shell ?? true
    title: "Run without asking"; note: "Program names, space separated. Commands that write always ask"
    value: (root.st?.shellAllow ?? []).join(" ")
    onSaved: v => root.api.set("shellAllow", v.split(/[\s,]+/).filter(w => w))
  }
  Row {
    visible: root.st?.shell ?? true
    width: root.width; height: 30; spacing: 10
    Item { width: 170; height: 1 }
    Btn { text: "Reset"; width: 70; onClicked: root.api.set("shellAllow", null) }
  }

  Row {
    visible: root.st?.shell ?? true
    width: root.width; height: 48; spacing: 10
    Component.onCompleted: root.st?.refreshScratch()
    Label { title: "Scratch memory"; note: "The shell's /tmp for this conversation, kept in memory. Cleared by a new conversation or on start"; width: root.width - 320; anchors.verticalCenter: parent.verticalCenter }
    Text { anchors.verticalCenter: parent.verticalCenter; font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fg
      text: ((root.st?.scratchUsed ?? 0) / 1048576).toFixed(1) + " of " + (root.st?.scratchMb ?? 256) + " MB" }
    Btn { anchors.verticalCenter: parent.verticalCenter; text: "Clear"; onClicked: root.st.clearScratch("") }
  }
  FieldRow {
    visible: root.st?.shell ?? true
    title: "Scratch limit (MB)"; note: "16 to 4096. A full /tmp stops isolated commands; also the biggest change you can Apply"
    value: String(root.st?.scratchMb ?? 256)
    onSaved: v => root.api.set("scratchMb", Math.max(16, Math.min(4096, parseInt(v) || 256)))
  }

  Section { text: "Display" }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "Text size"; note: "Chat text, one of irori's type-scale steps"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.textSize ?? "textSm"
      options: [{ l: "Normal " + root.t.textSm, v: "textSm" }, { l: "Med " + root.t.textMd, v: "textMd" },
                { l: "Large " + root.t.textLg, v: "textLg" }, { l: "XL " + root.t.textXl, v: "textXl" }]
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
