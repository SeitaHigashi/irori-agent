pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import "Tags.js" as Tags

// The AI panel's settings page (the gear). Text rows save on Enter or when the field loses focus.
// The API key is optional (local llama.cpp needs none) and goes to the Secret Service, per base URL.
Column {
  id: root
  property var api
  readonly property var st: api?.state
  readonly property var t: api?.theme
  function ink(a) { return t?.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  width: parent?.width ?? 440
  spacing: 8
  visible: !!api

  readonly property string tab: st?.settingsTab ?? "models"
  property string help: ""          // the hovered row's explanation, shown in the footer
  property bool allowPage: false    // Safety's "Run without asking" page
  property bool sitePage: false     // Safety's "Sites opened without asking" page
  property bool promptPage: false   // Chat's "Built-in prompts" page
  property string promptTitle: ""   // the prompt opened there (empty: the list)
  property int promptVariant: 0     // Each / Code
  onTabChanged: { help = ""; allowPage = false; sitePage = false; promptPage = false; promptTitle = ""; }

  // irori's hover / press layer (and tooltip) on the MouseArea this sits in, where this irori has it.
  component Fb: Item {
    property var tip
    property var accent
    Component.onCompleted: if (root.api?.feedback) root.api.feedback(parent, { tip, accent })
  }
  component Btn: Rectangle {
    id: bt
    property string text
    property bool primary: false
    signal clicked()
    width: 70; height: 26; radius: root.t.radiusSm ?? 7
    opacity: enabled ? 1 : 0.45
    color: primary && enabled ? root.t.accent : (bma.containsMouse && !root.api?.feedback) && enabled ? root.ink(0.1) : root.ink(0.06)
    Text { anchors.centerIn: parent; width: Math.min(implicitWidth, bt.width - 8); elide: Text.ElideRight; text: bt.text; font.family: root.t.font; font.pixelSize: root.t.textXs
      color: bt.primary && bt.enabled ? (root.t.onAccent ?? "white") : root.t.fg }
    MouseArea { id: bma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: if (bt.enabled) bt.clicked()
      Fb {} }
  }
  component Seg: Row {
    id: sg
    property var options: []
    property var value
    signal picked(var v)
    spacing: 3
    Repeater {
      model: root.t ? sg.options : []   // options that depend on st change before t is there
      delegate: Rectangle {
        required property var modelData
        width: sl.implicitWidth + 20; height: 26; radius: root.t.radiusSm ?? 7
        color: modelData.v === sg.value ? (root.t.card ?? "white") : root.ink(0.05)
        Text { id: sl; anchors.centerIn: parent; text: parent.modelData.l; font.family: root.t.font; font.pixelSize: root.t.textXs
          font.weight: parent.modelData.v === sg.value ? Font.DemiBold : Font.Normal; color: root.t.fg }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: sg.picked(parent.modelData.v)
          Fb {} }
      }
    }
  }
  component Switch2: Rectangle {
    property bool on
    signal toggled()
    width: 40; height: 24; radius: 12
    color: on ? root.t.accent : root.ink(0.18)
    Rectangle { y: 3; x: parent.on ? 19 : 3; width: 18; height: 18; radius: 9; color: "white" }
    MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: parent.toggled()
      Fb {} }
  }
  component Input: Rectangle {
    id: inp
    property string value
    property string placeholder
    property bool secret: false
    property bool mono: true
    readonly property alias text: ti.text
    signal saved(string v)
    signal entered(string v)
    function clear() { ti.text = ""; }
    height: 28; radius: root.t.radiusSm ?? 8
    color: root.t.card ?? "white"
    border.color: ti.activeFocus ? root.t.accent : root.t.control ?? root.ink(0.12)
    TextInput {   // allow-raw: settings field inside a plugin (irori's Field is not exported to plugins)
      id: ti
      x: 10; width: parent.width - 20; anchors.verticalCenter: parent.verticalCenter
      clip: true
      text: inp.value
      echoMode: inp.secret ? TextInput.Password : TextInput.Normal
      font.family: inp.mono ? root.t.mono : root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg
      selectByMouse: true
      onAccepted: { commit(); inp.entered(text); }
      onActiveFocusChanged: if (!activeFocus) commit()
      Keys.onEscapePressed: e => { text = inp.value; focus = false; e.accepted = true; }
      function commit() {
        if (inp.secret) { if (text) { inp.saved(text); text = ""; } return; }
        if (text !== inp.value) inp.saved(text);
      }
      Text { visible: !ti.text; width: parent.width; elide: Text.ElideRight; text: inp.placeholder; font: ti.font; color: root.t.fgDim }
    }
  }
  // One row: title left, control(s) right; its note goes to the footer while hovered.
  component Line: Item {
    id: ln
    property string title
    property string note
    default property alias controls: holder.data
    width: parent?.width ?? 0; height: 36
    onNoteChanged: if (hh.hovered) root.help = note
    HoverHandler { id: hh; onHoveredChanged: if (hovered) root.help = ln.note; else if (root.help === ln.note) root.help = "" }
    Text { anchors.verticalCenter: parent.verticalCenter; width: parent.width - holder.width - 10; elide: Text.ElideRight
      text: ln.title; font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: Font.Medium; color: root.t.fg }
    Row { id: holder; anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; spacing: 6 }
  }
  component Value: Text {
    anchors.verticalCenter: parent?.verticalCenter
    font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fg
  }
  component JItem: Rectangle {
    id: ji
    property string label
    property string sub
    property bool chosen
    signal picked()
    width: parent?.width ?? 0; height: 26; radius: root.t.radiusSm ?? 6
    color: chosen ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.12) : (jia.containsMouse && !root.api?.feedback) ? root.ink(0.05) : "transparent"
    Text { x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; elide: Text.ElideRight
      text: (ji.chosen ? "✓ " : "") + ji.label + (ji.sub ? "  · " + ji.sub : "")
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
    MouseArea { id: jia; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ji.picked()
      Fb {} }
  }
  // A model's tags: "Listed" from the fetched list (one), "Yours" typed (any number, offered on every model of the provider)
  component TagChip: Rectangle {
    id: tc
    property string text
    property bool on
    property bool removable
    property bool can: true   // false: picking it would give an id that is on already
    signal picked()
    signal removed()
    width: Math.min(tcRow.width + 16, 300); height: 24; radius: root.t.radiusSm ?? 7; clip: true
    opacity: can ? 1 : 0.45
    color: on ? root.t.accent : (tca.containsMouse && !root.api?.feedback) ? root.ink(0.08) : (root.t.card ?? "white")
    border.color: on ? "transparent" : root.ink(0.1)
    readonly property color fg: on ? (root.t.onAccent ?? "white") : root.t.fg
    MouseArea { id: tca; anchors.fill: parent; enabled: tc.can; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: tc.picked()
      Fb {} }
    Row {
      id: tcRow
      x: 8; anchors.verticalCenter: parent.verticalCenter; spacing: 6
      Value { text: tc.text; color: tc.fg }
      Text { visible: tc.removable; anchors.verticalCenter: parent.verticalCenter; text: "×"; font.family: root.t.font; font.pixelSize: root.t.textSm; color: tc.fg
        MouseArea { anchors.fill: parent; anchors.margins: -5; cursorShape: Qt.PointingHandCursor; onClicked: tc.removed()
          Fb {} } }
    }
  }
  component TagLabel: Text {
    width: 48; height: 24; verticalAlignment: Text.AlignVCenter
    font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim
  }
  component TagBox: Rectangle {
    id: tb
    property string modelId
    property var tp   // Tags.parts(modelId)
    property string prov: root.st.editing.name
    property bool unique: true   // the chat list can't hold an id twice
    signal chosen(string listed, var yours, var saved)   // saved: the provider's new typed tags, else undefined
    function free(listed, yours) { const n = Tags.join(tp.base, listed, yours); return !unique || n === modelId || !root.st.isOn(n); }
    function toggled(tag) { return tp.yours.includes(tag) ? tp.yours.filter(y => y !== tag) : tp.yours.concat([tag]); }
    width: parent?.width ?? 0; height: tbCol.height + 16; radius: root.t.radiusSm ?? 8
    color: root.ink(0.04)
    Column {
      id: tbCol
      x: 10; y: 8; width: parent.width - 20; spacing: 6
      Row {
        visible: tb.tp.options.some(o => o)
        width: parent.width
        TagLabel { text: "Listed" }
        Flow {
          width: parent.width - 48; spacing: 5
          Repeater {
            model: tb.tp.options
            TagChip {
              required property string modelData
              text: modelData ? ":" + modelData : "none"; on: tb.tp.listed === modelData
              can: tb.free(modelData, tb.tp.yours)
              onPicked: tb.chosen(modelData, tb.tp.yours, undefined)
            }
          }
        }
      }
      Row {
        width: parent.width
        TagLabel { text: "Yours" }
        Flow {
          width: parent.width - 48; spacing: 5
          Repeater {
            model: root.st.tagChoices(tb.modelId, tb.prov)
            TagChip {
              required property string modelData
              text: ":" + modelData; on: tb.tp.yours.includes(modelData); removable: can || !on
              can: tb.free(tb.tp.listed, tb.toggled(modelData))
              onPicked: tb.chosen(tb.tp.listed, tb.toggled(modelData), undefined)
              onRemoved: {   // no longer offered, and off this model; other models keep it
                const tag = modelData;
                tb.chosen(tb.tp.listed, tb.tp.yours.filter(y => y !== tag), root.st.savedTags(tb.prov).filter(x => x !== tag));
              }
            }
          }
          Input {
            width: 170; height: 24; placeholder: "Add a tag, then Enter"
            onEntered: v => {   // a typed tag that is in the list picks it there
              const tp = tb.tp, saved = root.st.savedTags(tb.prov), words = Tags.typed(v);
              if (!words.length) return;
              const add = words.filter((x, i) => words.indexOf(x) === i && !tp.options.includes(x));
              clear();
              tb.chosen(words.find(x => tp.options.includes(x)) ?? tp.listed, tp.yours.concat(add.filter(x => !tp.yours.includes(x))),
                saved.concat(add.filter(x => !saved.includes(x))));
            }
          }
        }
      }
      Row {
        width: parent.width
        TagLabel { text: "Sends" }
        Value { anchors.verticalCenter: undefined; width: parent.width - 48; height: Math.max(24, implicitHeight); verticalAlignment: Text.AlignVCenter; wrapMode: Text.WrapAnywhere; text: tb.modelId }
      }
    }
  }
  component Section: Text {
    topPadding: 8
    font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; font.letterSpacing: 0.6
    color: root.t.fgDim
  }
  component Scroll: Flickable {   // a fixed box with a thumb, so what is below the edge isn't missed
    id: fl
    clip: true; boundsBehavior: Flickable.StopAtBounds
    Rectangle {
      parent: fl
      visible: fl.contentHeight > fl.height
      anchors.right: parent.right; width: 3; radius: 2; color: root.ink(0.2)
      y: fl.visibleArea.yPosition * fl.height; height: fl.visibleArea.heightRatio * fl.height
    }
  }
  component Chip: Rectangle {
    id: ch
    property string text
    signal removed()
    width: chRow.width + 14; height: 24; radius: root.t.radiusSm ?? 7
    color: root.t.card ?? "white"
    border.color: root.ink(0.1)
    Row {
      id: chRow
      x: 8; anchors.verticalCenter: parent.verticalCenter; spacing: 6
      Value { text: ch.text }
      Text { anchors.verticalCenter: parent.verticalCenter; text: "×"; font.family: root.t.font; font.pixelSize: root.t.textSm; color: xa.containsMouse ? root.t.fg : root.t.fgDim
        MouseArea { id: xa; anchors.fill: parent; anchors.margins: -5; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ch.removed()
          Fb {} } }
    }
  }

  // ---- tabs ----
  Rectangle {
    width: root.width; height: 32; radius: root.t.radiusSm ?? 9
    color: root.ink(0.05)
    Row {
      x: 3; y: 3
      Repeater {
        model: [{ l: "Models", v: "models" }, { l: "Tools", v: "tools" }, { l: "Safety", v: "safety" }, { l: "Chat", v: "chat" }]
        Rectangle {
          required property var modelData
          readonly property bool sel: root.tab === modelData.v
          width: (root.width - 6) / 4; height: 26; radius: root.t.radiusSm ?? 7
          color: sel ? (root.t.card ?? "white") : (tba.containsMouse && !root.api?.feedback) ? root.ink(0.05) : "transparent"
          Text { anchors.centerIn: parent; text: parent.modelData.l; font.family: root.t.font; font.pixelSize: root.t.textSm
            font.weight: parent.sel ? Font.DemiBold : Font.Normal; color: root.t.fg }
          MouseArea { id: tba; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: if (root.st) root.st.settingsTab = parent.modelData.v
            Fb {} }
        }
      }
    }
  }

  // ---- Models: providers, then the edited one's models (fetched + switched on) ----
  property bool more: false
  property string modelQuery: ""
  property bool onOnly: false
  property string tagOpen: ""   // the model whose tags are open below its row
  // `saved` (optional): the provider's new list of typed tags
  function setTags(id, listed, yours, saved) {
    let next = Tags.join(Tags.split(id).base, listed, yours);
    if (st.isOn(next)) next = id;
    tagOpen = next;   // before the list is rebuilt, so the box stays open
    st.retag(id, next, saved);
  }
  readonly property var rows: root.st ? root.st.modelRows(modelQuery, onOnly) : []
  readonly property int shownMax: 60   // a long list (OpenRouter has hundreds) only draws the first rows
  Column {
    visible: root.tab === "models"
    width: root.width; spacing: 4
    Flow {
      width: parent.width; spacing: 6
      Repeater {
        model: root.st?.providers ?? []
        Rectangle {
          id: pv
          required property var modelData
          readonly property bool sel: modelData.name === root.st.editing.name
          width: pvt.implicitWidth + 24; height: 28; radius: root.t.radiusSm ?? 8
          color: sel ? (root.t.card ?? "white") : (pva.containsMouse && !root.api?.feedback) ? root.ink(0.06) : root.ink(0.03)
          border.color: sel ? root.ink(0.14) : "transparent"
          Text { id: pvt; anchors.centerIn: parent; text: pv.modelData.name
            font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: pv.sel ? Font.DemiBold : Font.Normal; color: root.t.fg }
          MouseArea { id: pva; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
            onClicked: { root.st.editName = pv.modelData.name; root.st.status = ""; }
              Fb {} }
        }
      }
      Btn { width: 40; text: "+"; onClicked: { root.st.addProvider(); root.more = true; } }
    }
    Line { title: "Base URL"; note: "An OpenAI-compatible endpoint"
      Input { width: 290; value: root.st?.editing.baseUrl ?? ""; onSaved: v => root.st.setProviderField("baseUrl", v.trim()) } }
    Line { title: "API key"; note: "Optional. Saved in the keyring, for this URL"
      Input { width: 290; secret: true; placeholder: "Type a key to save it"; onSaved: v => root.st.saveKey(v) } }
    Item {
      width: parent.width; height: 28
      Text { anchors.verticalCenter: parent.verticalCenter; text: (root.more ? "▾" : "▸") + " More: name, decision models, delete"
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
      MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.more = !root.more
        Fb {} }
    }
    Column {
      visible: root.more
      width: parent.width; spacing: 4
      Line { title: "Name"
        Input { width: 290; mono: false; value: root.st?.editing.name ?? ""; onSaved: v => root.st.setProviderField("name", v) } }
      Line { title: "Decision models"; note: "Ids for the auto-approval judge, space separated. Fetch list finds them where the server says"
        Input { width: 290; value: (root.st?.editing.decision ?? []).join(" ")
          onSaved: v => root.st.setProviderField("decision", v.split(/[\s,]+/).filter(w => w)) } }
      Btn { text: "Delete provider"; width: 110; enabled: (root.st?.providers.length ?? 0) > 1; onClicked: root.st.removeProvider() }
    }
    Line {
      title: "Models  " + (root.st?.editing.models?.length ?? 0) + " on" + ((root.st?.catalogs[root.st.editing.name]?.length ?? 0)
        ? " / " + root.st.catalogs[root.st.editing.name].length : "")
      note: "Fetch list reads the provider's /models (with its saved key)"
      Btn { width: 70; text: "On only"; primary: root.onOnly; onClicked: root.onOnly = !root.onOnly }
      Btn { width: 80; text: "Fetch list"; onClicked: root.st.check() }
    }
    Input {
      width: parent.width; placeholder: "Search models (Enter adds an id that is not listed)"
      onTextChanged: root.modelQuery = text
      onEntered: v => { if (v.trim() && root.rows.length === 0) { root.st.setModelOn(v, true); clear(); } }
    }
    Scroll {
      width: parent.width; height: root.more ? 90 : root.st?.isOn(root.tagOpen) ? 300 : 240
      contentHeight: mlist.implicitHeight
      Column {
        id: mlist
        width: parent.width
        Repeater {
          model: root.rows.slice(0, root.shownMax)
          Column {
            id: mr
            required property string modelData
            readonly property bool on: root.st.isOn(modelData)
            readonly property bool open: on && root.tagOpen === modelData
            readonly property var tp: on ? root.st.tagParts(modelData) : null
            readonly property string eff: (root.st.editing.models ?? []).find(m => m.id === modelData)?.effort ?? "low"
            readonly property bool sees: root.st.seesImages(modelData) === true
            width: mlist.width
            Item {
              width: parent.width; height: 30
              Switch2 { anchors.verticalCenter: parent.verticalCenter; scale: 0.75; transformOrigin: Item.Left; on: mr.on; onToggled: root.st.setModelOn(mr.modelData, !mr.on) }
              Text {   // eye: the server says it takes images
                visible: mr.sees
                anchors.right: mr.on ? mbtns.left : parent.right; anchors.rightMargin: 6; anchors.verticalCenter: parent.verticalCenter
                text: String.fromCodePoint(0xF06D0); font.family: root.t.mono; font.pixelSize: root.t.iconSm; color: root.t.accent
              }
              Text { x: 40; anchors.verticalCenter: parent.verticalCenter; width: parent.width - 40 - (mr.on ? mbtns.width + 6 : 0) - (mr.sees ? 22 : 0); elide: Text.ElideMiddle
                text: mr.tp?.base ?? mr.modelData; font.family: root.t.mono; font.pixelSize: root.t.textXs; color: mr.on ? root.t.fg : root.t.fgDim }
              Row {
                id: mbtns
                visible: mr.on
                anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; spacing: 6
                Btn {   // the id's tags: click to pick
                  readonly property string tags: mr.tp ? mr.modelData.slice(mr.tp.base.length) : ""
                  width: Math.min(150, tagm.width + 20)
                  text: (tags || "Tag") + (mr.open ? " ▴" : " ▾")
                  onClicked: root.tagOpen = mr.open ? "" : mr.modelData
                  TextMetrics { id: tagm; font.family: root.t.font; font.pixelSize: root.t.textXs; text: (mr.tp && mr.modelData.slice(mr.tp.base.length) || "Tag") + " ▾" }
                }
                Btn {   // reasoning effort: click to step through
                  visible: steps.length > 0
                  width: 74
                  readonly property var steps: root.st.effortSteps(mr.modelData)   // from the provider's /models when it says
                  text: (mr.eff || "effort off") + (steps.length > 1 ? " ▾" : "")
                  onClicked: root.st.setModelEffort(mr.modelData, steps[(steps.indexOf(mr.eff) + 1) % steps.length])
                }
              }
            }
            Loader { active: mr.open; visible: active; width: parent.width; sourceComponent: TagBox { modelId: mr.modelData; tp: mr.tp
              onChosen: (listed, yours, saved) => root.setTags(mr.modelData, listed, yours, saved) } }
          }
        }
        Text {
          visible: root.rows.some(id => root.st.seesImages(id) === true)
          topPadding: 4; font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fgDim
          text: String.fromCodePoint(0xF06D0) + "  Sees images, as the server says"
        }
        Text {
          visible: root.rows.length > root.shownMax || root.rows.length === 0
          width: parent.width; wrapMode: Text.Wrap
          font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim
          text: root.rows.length > root.shownMax ? (root.rows.length - root.shownMax) + " more: narrow the search"
              : root.modelQuery.trim() ? "No match. Enter adds \"" + root.modelQuery.trim() + "\" as a model id"
              : "No models yet: Fetch list, or type an id and press Enter"
        }
      }
    }
  }

  // ---- Tools ----
  Column {
    visible: root.tab === "tools"
    width: root.width
    onVisibleChanged: if (visible) root.st?.refreshSearchKey()
    Component.onCompleted: if (visible) root.st?.refreshSearchKey()
    Section { text: "SCREEN" }
    Line { title: "Let the AI see the screen"; note: "It takes a screenshot when it decides to (up to 3 per turn)"
      Switch2 { on: root.st?.look ?? true; onToggled: root.api.set("look", !on) } }
    Line { title: "Image long edge"; note: "Smaller is faster and uses less context"
      Seg { value: root.st?.imageEdge ?? 1280; options: [{ l: "768", v: 768 }, { l: "1280", v: 1280 }, { l: "1920", v: 1920 }]; onPicked: v => root.api.set("imageEdge", v) } }
    Section { text: "FILES" }
    Line { title: "Let the AI read and write files"; note: "Reads run like cat; every change shows a diff to apply first"
      Switch2 { on: root.st?.files ?? true; onToggled: root.api.set("files", !on) } }
    Section { text: "WEB SEARCH" }
    Line { title: "Search service"; note: "What web_search asks. Off: the AI has no web search, only web_fetch"
      Seg { value: root.st?.search?.id ?? "off"; options: [{ l: "Off", v: "off" }].concat((root.st?.searchServices ?? []).map(x => ({ l: x.name, v: x.id })))
        onPicked: v => { root.st.searchStatus = ""; root.api.set("searchService", v); Qt.callLater(root.st.refreshSearchKey); } } }
    Column {
      visible: !!root.st?.search
      width: parent.width
      Line { title: "API key"; note: "Saved in the keyring. Without one the AI gets no web_search. No keyring: ~/.config/irori/search-key-" + (root.st?.search?.id ?? "")
        Input { width: 290; secret: true; placeholder: root.st?.searchKeySaved ? "Saved. Type a new key to replace it" : "Type a key to save it"; onSaved: v => root.st.saveSearchKey(v) } }
      Line { title: "Test"; note: root.st?.searchStatus || "One real search, billed as one"
        Value { width: Math.min(implicitWidth, 230); elide: Text.ElideRight; text: root.st?.searchStatus || (root.st?.searchKeySaved ? "" : "No key saved") }
        Btn { text: "Check now"; width: 90; onClicked: root.st.searchCheck() } }
    }
    Section { text: "TOOLS" }
    Line { title: "Tool calling"; note: "Auto switches to code past the budget below"
      Seg { value: root.st?.toolMode ?? "auto"; options: [{ l: "Each", v: "each" }, { l: "Code", v: "code" }, { l: "Auto", v: "auto" }]; onPicked: v => root.api.set("toolMode", v) } }
    Line { title: "irori tool budget"; note: "Past it, only tools matching the question are sent; the rest via tool_search (tokens)"
      Seg { value: root.st?.toolBudget ?? 1500; options: [{ l: "500", v: 500 }, { l: "1500", v: 1500 }, { l: "4000", v: 4000 }, { l: "All", v: 1000000 }]; onPicked: v => root.api.set("toolBudget", v) } }
    Line { title: "Report every"; note: "Steps without a word before the AI must tell you how it is going"
      Seg { value: root.st?.reportEvery ?? 10; options: [{ l: "5", v: 5 }, { l: "10", v: 10 }, { l: "20", v: 20 }]; onPicked: v => root.api.set("reportEvery", v) } }
  }

  // ---- Safety: auto approval and the shell ----
  Column {
    id: safety
    visible: root.tab === "safety" && !root.allowPage && !root.sitePage
    width: root.width
    onVisibleChanged: if (visible) root.st?.refreshScratch()
    Component.onCompleted: if (visible) root.st?.refreshScratch()
    property bool judgeOpen: false
    property bool reviewOpen: false
    Section { text: "AUTO APPROVAL" }
    Line { title: "Auto-approve"; note: "Calls that would ask go to the judge, then the reviewer. Locking, power, file and shell writes always ask"
      Switch2 { on: root.st?.autoApprove ?? false; onToggled: root.st.setAutoApprove(!on) } }
    Line { title: "Judge model"; note: "A fast first check. Decision models only: Fetch list, or the provider's Decision models row"
      Btn { width: Math.min(implicit.implicitWidth + 24, 280); text: (root.st?.judgeModel ? root.st.judgeModel.id + " · " + root.st.judgeModel.provider : "None") + (safety.judgeOpen ? " ▴" : " ▾")
        onClicked: { safety.judgeOpen = !safety.judgeOpen; jq.clear(); }
        Text { id: implicit; visible: false; text: parent.text; font.family: root.t.font; font.pixelSize: root.t.textXs } } }
    Column {   // the judge model list: the decision models of all providers, with a filter
      visible: safety.judgeOpen
      width: parent.width; spacing: 1
      Input { id: jq; width: parent.width; mono: false; placeholder: "Search models" }
      Scroll {
        width: parent.width; height: Math.min(jlist.implicitHeight, 135)
        contentHeight: jlist.implicitHeight
        Column {
          id: jlist
          width: parent.width; spacing: 1
          JItem { label: "None"; chosen: !root.st?.judgeModel; onPicked: { root.api.set("judgeModel", { provider: "", id: "" }); safety.judgeOpen = false; } }
          Repeater {
            model: {
              const w = jq.text.toLowerCase().split(/\s+/).filter(x => x);
              return (root.st?.judgeModels ?? []).filter(m => w.every(x => (m.id + " " + m.provider).toLowerCase().includes(x)));
            }
            delegate: JItem {
              required property var modelData
              label: modelData.id
              sub: modelData.provider
              chosen: root.st?.judgeModel?.provider === modelData.provider && root.st?.judgeModel?.id === modelData.id
              onPicked: { root.api.set("judgeModel", { provider: modelData.provider, id: modelData.id }); safety.judgeOpen = false; }
            }
          }
        }
      }
    }
    Line { title: "Allow when it matches your request ≥ (%)"; note: "50 to 99"
      Input { width: 64; value: String(root.st?.judgeThreshold ?? 70); onSaved: v => { const n = parseInt(v); if (n) root.api.set("judgeThreshold", Math.max(50, Math.min(99, n))); } } }
    Line { title: "Reviewer model"; note: "Decides what the judge did not pass and file changes in the chat's folder, and tells the AI why it blocked. Models switched on for chat"
      Btn { width: Math.min(rimplicit.implicitWidth + 24, 280); text: (root.st?.reviewModel ? root.st.reviewModel.id + " · " + root.st.reviewModel.provider : "None") + (safety.reviewOpen ? " ▴" : " ▾")
        onClicked: { safety.reviewOpen = !safety.reviewOpen; rq.clear(); }
        Text { id: rimplicit; visible: false; text: parent.text; font.family: root.t.font; font.pixelSize: root.t.textXs } } }
    Column {
      visible: safety.reviewOpen
      width: parent.width; spacing: 1
      Input { id: rq; width: parent.width; mono: false; placeholder: "Search models" }
      Scroll {
        width: parent.width; height: Math.min(rlist.implicitHeight, 135)
        contentHeight: rlist.implicitHeight
        Column {
          id: rlist
          width: parent.width; spacing: 1
          JItem { label: "None"; chosen: !root.st?.reviewModel; onPicked: { root.api.set("reviewModel", null); safety.reviewOpen = false; } }
          Repeater {
            model: {
              const w = rq.text.toLowerCase().split(/\s+/).filter(x => x);
              return (root.st?.chatModels ?? []).filter(m => w.every(x => (m.id + " " + m.provider).toLowerCase().includes(x)));
            }
            delegate: JItem {
              required property var modelData
              label: modelData.id
              sub: modelData.provider
              chosen: root.st?.reviewModel?.provider === modelData.provider && root.st?.reviewModel?.chatId === modelData.id
              onPicked: { root.api.set("reviewModel", { provider: modelData.provider, id: modelData.id }); safety.reviewOpen = false; }
            }
          }
        }
      }
    }
    Column {
      id: rv
      readonly property var m: root.st?.reviewModel ?? null
      readonly property var steps: m ? root.st.effortSteps(m.id, m.provider) : []
      property bool tagging: false
      visible: !!m && !safety.reviewOpen
      width: parent.width
      Line { title: "Reviewer effort"; note: "For the reviewer only, not the chat"
        visible: rv.steps.length > 0
        Btn { width: 110; text: (rv.m?.effort || "effort off") + (rv.steps.length > 1 ? " ↻" : "")
          onClicked: root.st.setReview({ effort: rv.steps[(rv.steps.indexOf(rv.m.effort) + 1) % rv.steps.length] }) } }
      Line { title: "Reviewer tags"; note: "model:tag sent for the reviewer only, not the chat"
        Btn { width: 90; text: "Tag " + (rv.tagging ? "▴" : "▾"); onClicked: rv.tagging = !rv.tagging } }
      Loader { active: rv.tagging && !!rv.m; visible: active; width: parent.width
        sourceComponent: TagBox { modelId: rv.m.id; prov: rv.m.provider; unique: false; tp: root.st.tagParts(rv.m.id, rv.m.provider)
          onChosen: (listed, yours, saved) => root.st.setReviewTag(Tags.join(tp.base, listed, yours), saved) } }
    }
    Line { title: "Rules"; note: "In your words: places you trust, things to stop. Read by the judge and the reviewer"
      Input { width: 260; mono: false; placeholder: "Never push to main."; value: root.st?.reviewRules ?? ""; onSaved: v => root.api.set("reviewRules", v) } }
    Line { title: "Test"; note: root.st?.judgeStatus || "One sample call to the judge and the reviewer"
      Value { width: Math.min(implicitWidth, 230); elide: Text.ElideRight; text: root.st?.judgeStatus ?? "" }
      Btn { text: "Check now"; width: 90; onClicked: root.st.judgeCheck() } }
    Section { text: "WEB" }
    Line { title: "Sites opened without asking"; note: "After the AI has read from this PC, pages on other sites ask first"
      Btn { width: 90; text: root.sites.length + (root.sites.length === 1 ? " site ›" : " sites ›"); onClicked: { root.help = ""; root.sitePage = true; } } }
    Section { text: "SHELL" }
    Line { title: "Let the AI run commands"; note: "run_shell: joins with |, ||, && and ;. Anything not allowed asks first"
      Switch2 { on: root.st?.shell ?? true; onToggled: root.api.set("shell", !on) } }
    Column {
      visible: root.st?.shell ?? true
      width: parent.width
      Line { title: "Run without asking"; note: "Edit the commands that run without a card"
        Btn { width: 210; text: root.whole.length + " programs · " + (root.allow.length - root.whole.length) + " subcommands ›"; onClicked: { root.help = ""; root.allowPage = true; } } }
      Line { title: "Scratch used"; note: "The shell's /tmp for this conversation, in memory"
        Value { text: ((root.st?.scratchUsed ?? 0) / 1048576).toFixed(1) + " MB" }
        Btn { text: "Clear"; onClicked: root.st.clearScratch("") } }
      Line { title: "Scratch limit (MB)"; note: "16 to 4096. A full /tmp stops isolated commands; also the biggest change you can Apply"
        Input { width: 64; value: String(root.st?.scratchMb ?? 256); onSaved: v => root.api.set("scratchMb", Math.max(16, Math.min(4096, parseInt(v) || 256))) } }
    }
  }

  // ---- Sites opened without asking ----
  readonly property var sites: st?.webAllow ?? []
  // "https://www.docs.rs/" -> "docs.rs", "" when it is no site
  function siteOf(text) {
    const m = /^(?:https:\/\/)?(?:www\.)?([a-z0-9-]+(?:\.[a-z0-9-]+)+)(\/[^\s?#]*)?$/i.exec(text.trim());
    return m ? m[1].toLowerCase() + (m[2] ?? "").replace(/\/+$/, "") : "";
  }
  Column {
    visible: root.tab === "safety" && root.sitePage
    width: root.width; spacing: 6
    Item {
      width: parent.width; height: 36
      Text {
        anchors.verticalCenter: parent.verticalCenter
        text: "‹ Sites opened without asking"
        font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: Font.DemiBold; color: root.t.fg
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.sitePage = false
          Fb {} }
      }
    }
    Input {
      id: siteField
      width: parent.width; placeholder: "Add a site, e.g. docs.rs or github.com/me, then Enter"
      onEntered: v => {
        const s = root.siteOf(v);
        if (!s) return;
        if (!root.sites.includes(s)) root.api.set("webAllow", root.sites.concat([s]));
        clear();
      }
    }
    Text {   // what Enter would allow
      visible: !!siteField.text.trim()
      width: parent.width; wrapMode: Text.Wrap
      readonly property string e: root.siteOf(siteField.text)
      text: !e ? "Not a site: use a name like docs.rs, or a name and a path" : e.includes("/") ? "Allows " + e + " and pages under it" : "Allows every page on " + e + " (not its subdomains)"
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim
    }
    Scroll {
      width: parent.width; height: Math.min(slist.implicitHeight, 430)
      contentHeight: slist.implicitHeight
      Flow {
        id: slist
        width: parent.width; spacing: 4
        Repeater {
          model: root.sites
          Chip { required property string modelData; text: modelData; onRemoved: root.api.set("webAllow", root.sites.filter(x => x !== modelData)) }
        }
      }
    }
  }

  // ---- Run without asking: one word = any arguments, more words = only commands starting with them ----
  // curl always asks (the agent ignores it on the list), so it isn't shown or added
  function isCurl(e) { return e.trim().split(/\s+/)[0] === "curl"; }
  readonly property var allow: (st?.shellAllow ?? []).filter(e => !isCurl(e))
  readonly property var whole: allow.filter(e => !e.includes(" "))
  readonly property var subs: {
    const by = {};
    for (const e of allow) {
      const i = e.indexOf(" ");
      if (i < 0) continue;
      const k = e.slice(0, i);
      by[k] = (by[k] ?? []).concat([{ entry: e, sub: e.slice(i + 1) }]);
    }
    return Object.keys(by).map(k => ({ program: k, list: by[k] }));
  }
  function addAllowed(text) {
    const e = text.trim().split(/\s+/).join(" ");
    if (e && !isCurl(e) && !allow.includes(e)) api.set("shellAllow", allow.concat([e]));
  }
  function removeAllowed(e) { api.set("shellAllow", allow.filter(x => x !== e)); }
  Column {
    visible: root.tab === "safety" && root.allowPage
    width: root.width; spacing: 6
    Item {
      width: parent.width; height: 36
      Text {
        anchors.verticalCenter: parent.verticalCenter
        text: "‹ Run without asking"
        font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: Font.DemiBold; color: root.t.fg
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.allowPage = false
          Fb {} }
      }
      Btn { anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; text: "Reset to default"; width: 120; onClicked: root.api.set("shellAllow", null) }
    }
    Input {
      id: addField
      width: parent.width; placeholder: "Add a command, e.g. ls or git log, then Enter"
      onEntered: v => { root.addAllowed(v); if (!root.isCurl(v)) clear(); }
    }
    Text {   // what Enter would allow
      visible: !!addField.text.trim()
      width: parent.width; wrapMode: Text.Wrap
      readonly property string e: addField.text.trim().split(/\s+/).join(" ")
      text: root.isCurl(e) ? "curl always asks. For public pages, allow the site under \"Sites opened without asking\"."
        : e.includes(" ") ? "Allows only commands starting with \"" + e + "\"" : "Allows " + e + " with any arguments"
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.isCurl(e) ? root.t.danger ?? "#B03A2E" : root.t.fgDim
    }
    Scroll {
      width: parent.width; height: Math.min(alist.implicitHeight, 430)
      contentHeight: alist.implicitHeight
      Column {
        id: alist
        width: parent.width; spacing: 6
        Section { text: "ONLY THESE SUBCOMMANDS" }
        Repeater {
          model: root.subs
          Row {
            id: grp
            required property var modelData
            width: alist.width; spacing: 8
            Value { width: 80; anchors.verticalCenter: undefined; topPadding: 5; elide: Text.ElideRight; text: grp.modelData.program; font.weight: Font.Medium }
            Flow {
              width: parent.width - 88; spacing: 4
              Repeater {
                model: grp.modelData.list
                Chip { required property var modelData; text: modelData.sub; onRemoved: root.removeAllowed(modelData.entry) }
              }
            }
          }
        }
        Section { text: "WHOLE PROGRAM (ANY ARGUMENTS)" }
        Flow {
          width: parent.width; spacing: 4
          Repeater {
            model: root.whole
            Chip { required property string modelData; text: modelData; onRemoved: root.removeAllowed(modelData) }
          }
        }
      }
    }
  }

  // ---- Built-in prompts: every text the agent sends on its own, read only ----
  readonly property var prompt: (st?.prompts ?? []).find(x => x.title === promptTitle) ?? null
  readonly property string promptText: prompt ? (prompt.variants[promptVariant] ?? prompt.variants[0]).text : ""
  // ⟦name⟧ marks what is filled in when a message is sent
  function marked(text) {
    const esc = text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    const bg = root.t ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.2) : "transparent";
    // <br>, not newlines: a placeholder that fills a line would tint the lines after it
    return "<span style='white-space:pre-wrap'>" + esc.replace(/⟦([^⟧]*)⟧/g, "<span style='background-color:" + bg + "'>$1</span>").replace(/\n/g, "<br>") + "</span>";
  }
  Column {
    visible: root.tab === "chat" && root.promptPage
    width: root.width; spacing: 6
    Item {
      width: parent.width; height: 36
      Text {
        anchors.verticalCenter: parent.verticalCenter
        text: "‹ " + (root.prompt?.title ?? "Built-in prompts")
        font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: Font.DemiBold; color: root.t.fg
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor
          onClicked: if (root.prompt) { root.promptTitle = ""; root.help = ""; } else root.promptPage = false
          Fb {} }
      }
      Btn { visible: !!root.prompt; anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; text: "Copy"
        onClicked: root.st.copyText(root.promptText.replace(/⟦/g, "[").replace(/⟧/g, "]")) }
    }
    Text {
      visible: !root.st?.prompts.length
      width: parent.width; wrapMode: Text.Wrap
      text: root.st?.promptsError || "Loading…"
      font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim
    }
    Scroll {
      visible: !root.prompt
      width: parent.width; height: Math.min(plist.implicitHeight, 430)
      contentHeight: plist.implicitHeight
      Column {
        id: plist
        width: parent.width; spacing: 2
        Repeater {
          model: root.st?.prompts ?? []
          Column {
            id: pr
            required property var modelData
            required property int index
            width: plist.width
            Section { visible: pr.index === 0 || root.st.prompts[pr.index - 1].group !== pr.modelData.group; text: pr.modelData.group }
            JItem { label: pr.modelData.title; sub: pr.modelData.note
              onPicked: { root.promptVariant = 0; root.help = ""; root.promptTitle = pr.modelData.title; } }
          }
        }
      }
    }
    Row {
      visible: (root.prompt?.variants.length ?? 0) > 1
      spacing: 8
      Text { anchors.verticalCenter: parent.verticalCenter; text: "Tool calling is Auto: shown for"; font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
      Seg { value: root.promptVariant; options: (root.prompt?.variants ?? []).map((v, i) => ({ l: v.name, v: i })); onPicked: v => root.promptVariant = v }
    }
    Scroll {
      id: pbody
      visible: !!root.prompt
      width: parent.width; height: Math.min(ptext.implicitHeight, 430)
      contentHeight: ptext.implicitHeight
      onVisibleChanged: contentY = 0
      TextEdit {   // allow-raw: read-only selectable text (plugins can't use irori's Field)
        id: ptext
        width: parent.width
        readOnly: true; selectByMouse: true
        wrapMode: TextEdit.Wrap
        textFormat: TextEdit.RichText
        text: root.marked(root.promptText)
        font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fg
        onTextChanged: pbody.contentY = 0
      }
    }
  }

  // ---- Chat ----
  Column {
    visible: root.tab === "chat" && !root.promptPage
    onVisibleChanged: if (visible) root.st?.refreshLogs()
    Component.onCompleted: if (visible) root.st?.refreshLogs()
    width: root.width
    Section { text: "DISPLAY" }
    Line { title: "Text size"; note: "Chat text, one of irori's type-scale steps"
      Seg { value: root.st?.textSize ?? "textSm"; options: [{ l: "Normal", v: "textSm" }, { l: "Med", v: "textMd" }, { l: "Large", v: "textLg" }, { l: "XL", v: "textXl" }]; onPicked: v => root.api.set("textSize", v) } }
    Line { title: "Text reveal"; note: "Reply text appears as if typed, even from servers that send it at once"
      Seg { value: root.st?.textMode ?? "char"; options: [{ l: "By char", v: "char" }, { l: "By line", v: "line" }, { l: "As received", v: "raw" }]; onPicked: v => root.api.set("textMode", v) } }
    Section { text: "THREADS" }
    Line { title: "Threads at once"; note: "Threads Main starts beyond this wait as Queued"
      Seg { value: root.st?.threadLimit ?? 2; options: [{ l: "1", v: 1 }, { l: "2", v: 2 }, { l: "3", v: 3 }, { l: "4", v: 4 }]; onPicked: v => root.api.set("threadLimit", v) } }
    Line { title: "Keep history"; note: "Older threads are deleted when the list opens"
      Seg { value: root.st?.historyDays ?? 30; options: [{ l: "7 days", v: 7 }, { l: "30 days", v: 30 }, { l: "Forever", v: 0 }]; onPicked: v => root.api.set("historyDays", v) } }
    Section { text: "PROMPTS" }
    Line { title: "Extra instructions"; note: "Added to the system prompt"
      Input { width: 260; mono: false; placeholder: "Added to the system prompt"; value: root.st?.system ?? ""; onSaved: v => root.api.set("system", v) } }
    Line { title: "Built-in prompts"; note: "Every text irori-agent sends to a model on its own. Read only"
      Btn { text: "View"; onClicked: { root.help = ""; root.promptPage = true; root.st.loadPrompts(); } } }
    Section { text: "LOG" }
    Line { title: "Log turns for tuning"; note: "Saves prompts, tool results and judge decisions on this PC. They can hold private text"
      Switch2 { on: root.st?.logTurns ?? false; onToggled: root.api.set("logTurns", !on) } }
    Line { title: "Keep logs"; note: "Older logs are deleted when the next turn starts; all of them stay under 500 MB"
      Seg { value: root.st?.logDays ?? 30; options: [{ l: "7 days", v: 7 }, { l: "30 days", v: 30 }, { l: "90 days", v: 90 }]; onPicked: v => root.api.set("logDays", v) } }
    Line { title: "Logs on this PC"; note: root.st?.logDir ?? ""
      Value { text: ((root.st?.logBytes ?? 0) / 1048576).toFixed(1) + " MB" }
      Btn { width: 90; text: "Show folder"; enabled: (root.st?.logBytes ?? 0) > 0; onClicked: Quickshell.execDetached(["xdg-open", root.st.logDir]) }
      Btn { text: "Clear"; onClicked: root.st?.clearLogs() } }
  }

  // ---- footer: the hovered row's note ----
  Rectangle { width: root.width; height: 1; color: root.ink(0.08) }
  Text {
    width: root.width; height: 30; wrapMode: Text.Wrap; elide: Text.ElideRight; maximumLineCount: 2
    text: root.help || (root.tab === "models" ? root.st?.status || "Switch models on here; the chat lists them all (Ctrl+P)"
        : root.promptPage ? (root.prompt ? "Colored parts are filled in when a message is sent" : "Read only: what irori-agent sends with today's settings")
        : root.allowPage ? "Commands that write always ask, even for these" : root.sitePage ? "Pages here open without a card, even after the AI has read from this PC" : "Hover a row for details")
    font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim
  }
}
