pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes
import QtQuick.Window
import Quickshell
import Quickshell.Io
import "Fences.js" as F

// The AI panel (widget grid 1x6): chat, history and settings in one column (design: docs in the irori AI design doc).
// The host gives it the widget's width and height; the chat list fills the space between the header and the input.
// In the bottom island Stage.qml sets `stageH` and the column keeps its natural height.
// Keys (input focused): Enter send, Shift+Enter newline, Ctrl+N new, Ctrl+O history,
// Ctrl+1 / Ctrl+2 attach the screen / the focused window, Ctrl+Y copy the last answer, Ctrl+Shift+Y copy all, Ctrl+S save as Markdown,
// Esc is irori's (closes the panel / bottom island; a running turn goes on): it is taken here only for a menu or a card.
// Ctrl+A auto-approval on/off, Ctrl+P next model (the chip at the bottom lists the switched-on models of all providers).
// While a tool waits for approval: Enter runs it, Esc declines (several: one card at a time, oldest first).
// It exists only while open; the conversations live in State. It draws Main, a project's chat or the opened thread (`pane`).
Column {
  id: root
  required property var api
  readonly property var st: api.state
  property string pane: ""         // "" the panel: the opened thread, else the opened chat; "main" / "thread": one side of the bottom island
  readonly property var c: pane === "main" ? st?.project ?? st?.main : pane === "thread" ? st?.current : st?.current ?? st?.project ?? st?.main
  readonly property bool isMain: c?.isMain ?? true
  readonly property bool manager: c?.manager ?? true   // Main or a project's chat
  readonly property string projectName: st?.projects.find(p => p.id === c?.projectId)?.name ?? ""
  function back() { if (c.isProject || !c.projectId) st.openMain(); else st.openProject(c.projectId); }
  property bool ready: false
  onCChanged: if (ready && c) enter()
  function enter() {
    openTools = ({}); openGroups = ({}); folderMenu = false;
    input.text = c.draft; input.cursorPosition = input.length;
    st.seen(c);
    view = st.draftProject && pane === "" ? "project" : "chat";
    if (!isMain) c.loadFolder(c.folder);
    flick.latest();
  }
  readonly property var t: api.theme
  function ink(a) { return t.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  readonly property color card: t.card ?? "white"
  readonly property color warn: t.danger ?? "#B03A2E"
  property string view: "chat"     // chat | history | project | artifacts
  // the form is a view here; beside the chat, a wide bottom island has its own column for it
  function syncForm() {
    if (!ready) return;
    if (pane === "" && st.draftProject) view = "project";
    else if (view === "project" && (pane !== "" || isMain)) view = "chat";
  }
  onPaneChanged: syncForm()
  Connections { target: root.st; function onDraftProjectChanged() { root.syncForm(); } }
  onViewChanged: if (view === "chat") input.forceActiveFocus()
  property bool profMenu: false    // the model list above the bottom row
  property bool folderMenu: false  // recent folders and the instruction files, above the folder chip
  // Chat text size: one of irori's type-scale steps (Settings > Appearance > text size); notes and tool
  // details go one step smaller.
  readonly property var smaller: ({ textSm: "textXs", textMd: "textSm", textLg: "textMd", textXl: "textLg" })
  readonly property string sizeKey: smaller[st?.textSize] ? st.textSize : "textSm"
  readonly property int body: t[sizeKey] ?? t.textSm
  readonly property int small: t[smaller[sizeKey]] ?? t.textXs
  // Code colors: the accent's hue turned by 0 / 120 / 240 degrees, so they follow the wallpaper and the color mode
  function hex(c) { return String(Qt.rgba(c.r, c.g, c.b, 1)); }
  function turn(c, d) { return hex(Qt.hsla((c.hslHue + d) % 1, c.hslSaturation, c.hslLightness, 1)); }
  readonly property var codeColors: ({ kw: hex(t.accent), str: turn(t.accent, 1 / 3), num: turn(t.accent, 2 / 3), com: hex(t.fgDim) })
  // irori's hover / press layer (and tooltip) on the MouseArea this sits in, where this irori has it.
  component Fb: Item {
    property var tip
    property var accent
    Component.onCompleted: if (root.api?.feedback) root.api.feedback(parent, { tip, accent })
  }
  // Colored RichText for a piece of code: `irori-agent highlight` (tree-sitter) runs once per code + language
  // and the answer is kept in State.hlCache. html stays "" for a language it doesn't know (the code shows plain).
  component Hl: Process {
    id: hp
    property string code
    property string lang
    property bool want: true
    property string html: ""
    readonly property string key: lang + "\u0001" + code
    function start() {
      if (!want || !lang || !code) return;
      const hit = root.st.hlCache[key];
      if (hit !== undefined) { html = hit; return; }
      const c = root.codeColors;
      command = root.st.agentCmd(["highlight", lang, c.kw, c.str, c.num, c.com]);
      running = true;
    }
    onWantChanged: start()
    Component.onCompleted: start()
    stdinEnabled: true
    onStarted: { write(code); stdinEnabled = false; }
    stdout: StdioCollector { onStreamFinished: { hp.html = text; root.st.cacheHl(hp.key, text); } }
  }
  // In irori's bottom island (Stage.qml): the chat fills `stageH` and the history has its own column. 0 = the panel.
  property real stageH: 0
  readonly property bool stage: stageH > 0
  // The host sets the panel's width; in the bottom island Stage.qml gives it the column's width.
  width: 0
  height: root.stage ? implicitHeight : 0
  spacing: 10
  // Height of the other visible children plus the spacing before `skip`.
  function restHeight(skip) {
    let h = 0;
    for (let i = 0; i < children.length; i++) {
      const c = children[i];
      if (c !== skip && c.visible && c.height > 0) h += c.height + spacing;
    }
    return h;
  }

  Component.onCompleted: {
    if (st) { st.views++; if (c) { enter(); restore(); } st.loadThreads(); }
    ready = true;
    input.forceActiveFocus();
  }
  Component.onDestruction: if (st) {
    if (st.reopen && !stage) st.kept = { tools: openTools, groups: openGroups, y: flick.follow ? -1 : flick.contentY };
    st.views--;
  }
  function restore() {
    const k = st.kept;
    if (!k) return;
    st.kept = null;
    openTools = k.tools; openGroups = k.groups;
    if (k.y >= 0) { flick.follow = false; flick.backTo = k.y; flick.settle(); }
  }

  component Icon: Text {
    property int code
    text: String.fromCodePoint(code)
    font.family: root.t.mono
    font.pixelSize: root.t.iconSm
    color: root.t.fg
  }
  component IconBtn: Rectangle {
    id: ib
    property int code
    property bool on: false
    property string tip: ""
    signal clicked()
    width: 26; height: 26; radius: root.t.radiusSm ?? 8
    color: on ? root.t.accent : (ma.containsMouse && !root.api?.feedback) ? root.ink(0.09) : root.ink(0.05)
    Icon { anchors.centerIn: parent; code: ib.code; color: ib.on ? root.t.onAccent : root.t.fg }
    MouseArea { id: ma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ib.clicked()
      Fb { tip: ib.tip; accent: ib.on } }
  }
  component Btn: Rectangle {
    id: b
    property string label
    property bool primary: false
    property real maxWidth: 10000
    signal clicked()
    width: Math.min(bl.implicitWidth + 24, maxWidth); height: 30; radius: root.t.radiusSm ?? 9
    color: primary ? root.t.accent : (bm.containsMouse && !root.api?.feedback) ? root.ink(0.09) : root.ink(0.06)
    Text { id: bl; anchors.centerIn: parent; width: Math.min(implicitWidth, b.width - 24); elide: Text.ElideMiddle; textFormat: Text.PlainText; text: b.label; font.family: root.t.font; font.pixelSize: root.t.textSm
      color: b.primary ? root.t.onAccent : root.t.fg }
    MouseArea { id: bm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: b.clicked()
      Fb { accent: b.primary } }
  }
  // Consecutive tool rows, and the thinking between them, become one {kind: "tools", rows} block (design doc:
  // grouped tool calls); run_code's own calls (sub) stay in it, drawn under run_code
  function parsed(s) { try { return JSON.parse(s) ?? {}; } catch (x) { return {}; } }
  function threadOf(it) { return it.kind === "tool" && (it.name === "start_thread" || it.name === "assign_project") ? parsed(it.result).id ?? "" : ""; }
  // the artifacts a run of tool calls wrote: one card each
  function madeBy(calls) {
    const names = [];
    for (const r of calls) {
      const res = r.result ? parsed(r.result) : {};
      for (const n of res.artifacts ?? (res.artifact ? [res.artifact] : [])) if (!names.includes(n)) names.push(n);
    }
    return names;
  }
  function grouped(items) {
    const out = [];
    let run = [];   // the tool and thinking rows since anything else; a lone call stays as it is, without a header
    function end() {
      const calls = run.filter(r => r.kind === "tool");
      if (calls.length > 1) out.push({ kind: "tools", uid: "g" + calls[0].uid, rows: run });
      else for (const r of run) out.push(r.kind === "tool" ? { kind: "tools", uid: "g" + r.uid, rows: [r] } : r);
      for (const name of madeBy(calls)) out.push({ kind: "artifact", uid: "a" + calls[0].uid + name, name: name });
      run = [];
    }
    for (const it of items) {
      const thread = threadOf(it);
      const asked = it.kind === "tool" && it.name === "ask_project" ? parsed(it.result) : null;
      if (it.kind === "reasoning" || (it.kind === "tool" && !thread && asked?.answer === undefined)) { run.push(it); continue; }
      end();
      if (thread) out.push({ kind: "thread", uid: it.uid, id: thread, title: parsed(it.args).title ?? parsed(it.result).name ?? "" });
      else if (asked?.answer !== undefined) out.push({ kind: "asked", uid: it.uid, from: "", to: asked.project, id: asked.id, question: asked.question, answer: asked.answer });
      else out.push(it);
    }
    end();
    return out;
  }
  readonly property var blocks: grouped(c?.items ?? [])
  readonly property var byUid: {
    const m = {};
    for (const it of c?.items ?? []) m[it.uid] = it;
    for (const b of blocks) m[b.uid] = b;
    return m;
  }
  property var openGroups: ({})   // group uid -> expanded
  property var openTools: ({})    // tool row uid -> its detail card is open
  function flip(map, uid) { const o = Object.assign({}, map); o[uid] = !o[uid]; return o; }
  function toggleTool(uid) { openTools = flip(openTools, uid); flick.anchor = uid; if (openTools[uid]) { flick.follow = false; flick.openedAt = Date.now(); } }
  function toggleGroup(uid) { openGroups = flip(openGroups, uid); flick.anchor = 0; if (openGroups[uid]) flick.follow = false; }
  readonly property int firstUid: c?.items[0]?.uid ?? 0
  component Small: Text {
    textFormat: Text.PlainText   // shows the model's words: never as HTML or Markdown
    width: parent?.width ?? 0
    wrapMode: Text.Wrap
    font.family: root.t.font
    font.pixelSize: root.t.textSm
    color: root.t.fgDim
  }

  // Diff lines from the agent (first char: " ", "+", "-" or "⋯"), 12 of them until "Show all"
  component DiffView: Column {
    id: dv
    property var lines: []
    property int more: 0    // lines the agent left out
    property bool all: false
    width: parent?.width ?? 0
    spacing: 4
    ListView {
      width: dv.width
      height: Math.min(contentHeight, 320)
      clip: true
      boundsBehavior: Flickable.StopAtBounds
      model: dv.all ? dv.lines : dv.lines.slice(0, 12)
      delegate: Rectangle {
        required property string modelData
        readonly property string sign: modelData[0] ?? " "
        width: ListView.view.width; height: dl.implicitHeight + 2
        color: sign === "+" ? Qt.rgba(0.16, 0.6, 0.3, 0.18) : sign === "-" ? Qt.rgba(0.8, 0.2, 0.15, 0.16) : "transparent"
        Text { id: dl; x: 6; y: 1; width: parent.width - 12; wrapMode: Text.WrapAnywhere; textFormat: Text.PlainText   // a file's own markup must not hide anything
          text: parent.modelData; font.family: root.t.mono; font.pixelSize: root.small
          color: parent.sign === "+" || parent.sign === "-" ? root.t.fg : root.t.fgDim }
      }
    }
    Text { visible: dv.lines.length > 12; text: dv.all ? "Show less" : "Show all " + dv.lines.length + " lines"
      font.family: root.t.font; font.pixelSize: root.small; color: root.t.accent
      MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: dv.all = !dv.all
        Fb {} } }   // allow-raw: inline link
    Small { visible: dv.more > 0; color: root.warn; text: dv.more + " more changed or nearby lines are not shown here" }
  }

  // ---- header ----
  Row {
    width: parent.width
    spacing: 6
    IconBtn { id: back; visible: root.view === "chat" && !root.isMain || root.view === "project" || root.view === "artifacts"; code: root.pane === "thread" ? 0xF0156 : 0xF0141; tip: "Back"; onClicked: { if (root.view === "artifacts") { root.view = "chat"; return; } if (root.view !== "project") return root.back(); root.st.draftProject = false; root.view = "chat"; } }   // close / chevron-left
    Text {
      width: parent.width - (back.visible ? 32 : 0) - ((canExport ? 5 : 3) - (root.stage ? 1 : 0) + (info.visible ? 1 : 0)) * 32
      readonly property bool canExport: root.view === "chat" && (root.c?.items.length ?? 0) > 0
      anchors.verticalCenter: parent.verticalCenter
      elide: Text.ElideRight
      textFormat: Text.PlainText
      font.family: root.t.font; font.pixelSize: root.t.textMd; font.weight: Font.DemiBold
      color: root.t.fg
      text: root.view === "artifacts" ? "Artifacts" : root.view === "history" ? "Threads" : root.view === "project" ? (root.st?.draftProject ? "New project" : root.projectName)
        : (root.c?.title() ?? "") + (root.manager && !root.stage ? " ▾" : "")
      MouseArea { anchors.fill: parent; enabled: !root.stage && root.manager; cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor; onClicked: root.toggleView("history")
        Fb {} }   // allow-raw: title opens the tree
    }
    IconBtn { id: info; visible: root.pane === "" && root.view !== "history" && root.view !== "artifacts" && (root.c?.isProject ?? false); code: 0xF02FD; on: root.view === "project"; tip: "Folder, instructions, memory"; onClicked: root.toggleView("project") }   // information
    IconBtn { visible: root.view === "chat" && (root.c?.items.length ?? 0) > 0; code: 0xF018F; tip: "Copy all as Markdown (Ctrl+Shift+Y)"; onClicked: root.c.copyAll() }   // content-copy
    IconBtn { visible: root.view === "chat" && (root.c?.items.length ?? 0) > 0; code: 0xF0193; tip: "Save as Markdown (Ctrl+S)"; onClicked: root.c.saveAll() }           // content-save
    IconBtn { code: 0xF0415; tip: "New thread (Ctrl+N)"; onClicked: { root.st.newThread(); root.view = "chat"; } }  // plus
    IconBtn { visible: !root.stage; code: 0xF02DA; on: root.view === "history"; tip: "Threads (Ctrl+O)"; onClicked: root.toggleView("history") }   // history
    IconBtn { code: 0xF0493; tip: "Settings"; onClicked: root.api.openSettings() }          // cog
  }
  function toggleView(v) {
    view = view === v ? "chat" : v;
    if (view === "history") st.loadThreads();
    if (view === "artifacts") { st.loadVault(); st.vaultError = ""; }
    if (view === "chat") input.forceActiveFocus();
  }

  // Main: how the threads stand (a click opens the tree)
  Row {
    id: chips
    readonly property var mine: (root.st?.threads ?? []).filter(t => (t.project ?? "") === (root.c?.projectId ?? "") && !root.st.trashed.includes(t.id))
    readonly property var states: mine.map(t => root.st.stateOf(t.id))
    readonly property int working: states.filter(x => x === "Working" || x === "Queued").length
    readonly property int asking: root.st?.waiting ?? 0
    readonly property int fresh: mine.filter(t => t.unread).length
    visible: root.view === "chat" && root.manager && !root.stage && (working > 0 || asking > 0 || fresh > 0)
    spacing: 6
    Repeater {
      model: [chips.working ? chips.working + " working" : "", chips.asking ? chips.asking + " waiting for you" : "", chips.fresh ? chips.fresh + " new result" + (chips.fresh > 1 ? "s" : "") : ""].filter(x => x)
      Btn { required property string modelData; height: 24; label: modelData; onClicked: root.toggleView("history") }
    }
  }

  // ---- chat ----
  Flickable {
    id: flick
    visible: root.view === "chat"
    width: parent.width
    // The host fixes the panel's height; the chat list takes what the header, cards and input leave.
    // In the bottom island it fills stageH instead.
    height: root.stage ? Math.max(80, root.stageH - root.restHeight(flick))
                       : Math.max(0, root.height - root.restHeight(flick))
    clip: true
    // Held while the user scrolls: Flickable cuts a wheel movement off when its content grows. Reaching the end the
    // movement began with counts as reaching the end.
    Binding on contentHeight { value: msgs.implicitHeight; when: !flick.moving; restoreMode: Binding.RestoreNone }
    boundsBehavior: Flickable.StopAtBounds
    // Follow the stream only from the bottom and with no detail card open; otherwise the view stays where it is
    // (design doc: stay put while a detail is open).
    property bool follow: true
    property real backTo: -1       // where to return to once the content is laid out again
    property int anchor: 0         // the tool row last clicked: it keeps its place when rows above it come and go
    readonly property int cards: (root.c?.items ?? []).filter(it => root.openTools[it.uid]).length
    function atEnd() { return contentY >= contentHeight - height - 1; }
    function moveTo(y) { contentY = Math.max(0, y); }
    function track() { backTo = -1; follow = !cards && atEnd(); }
    function latest() { follow = true; backTo = -1; settle(); }
    function settle() {
      if (follow) moveTo(contentHeight - height);
      else if (backTo >= 0) { if (contentHeight - height >= backTo) { moveTo(backTo); backTo = -1; } }
      else if (!cards && atEnd()) follow = true;
    }
    function shift(from, to, h) { if (!follow && backTo < 0 && from < contentY + height && from + h > contentY) moveTo(contentY + to - from); }
    property real openedAt: 0
    function show(y, h) { if (Date.now() - openedAt < 300 && y + h > contentY + height) moveTo(Math.min(y, y + h - height)); }   // a card just opened at the bottom
    onContentHeightChanged: settle()
    onHeightChanged: settle()
    onMovementStarted: track()
    onContentYChanged: if (moving) track()   // Flickable corrects contentY by itself too
    onMovementEnded: track()

    Btn {
      z: 1
      visible: !flick.follow && !flick.atEnd()
      anchors.horizontalCenter: parent.horizontalCenter
      y: flick.contentY + flick.height - height - 8
      radius: 15
      label: "↓ Latest"; primary: true
      onClicked: flick.latest()
    }

    Column {
      id: msgs
      width: flick.width
      spacing: 10

      Column {
        visible: (root.c?.items.length ?? 0) === 0
        width: parent.width
        topPadding: root.stage ? Math.max(20, flick.height / 3) : 120
        spacing: 8
        Text { anchors.horizontalCenter: parent.horizontalCenter; text: "What can I help with?"
          font.family: root.t.font; font.pixelSize: root.t.textLg; font.weight: Font.DemiBold; color: root.t.fg }
        Small { horizontalAlignment: Text.AlignHCenter
          text: (root.manager ? "Longer work runs in threads. " : "") + (root.st?.blind ? "This model can't see the screen." : (root.st?.look ?? true) ? "For questions about the screen, the AI looks when it needs to." : "The AI does not look at the screen (turn on in Settings).") }
      }

      Repeater {
        model: ScriptModel { values: root.blocks.map(b => b.uid) }
        delegate: Item {
          id: row
          required property var modelData
          readonly property var now: root.byUid[modelData]
          property var it: null   // set only when it really changed: the rest of the chat isn't evaluated again on every event
          onNowChanged: if (now && now !== it) it = now
          width: msgs.width
          height: content.height
          Loader {
            id: content
            width: parent.width
            sourceComponent: !row.it ? null : row.it.kind === "user" ? userC : row.it.kind === "assistant" ? asstC
              : row.it.kind === "thread" ? threadC : row.it.kind === "reasoning" ? thinkC : row.it.kind === "tools" ? groupC : row.it.kind === "plan" ? planC : row.it.kind === "report" ? reportC : row.it.kind === "handover" ? handoverC : row.it.kind === "asked" ? askedC : row.it.kind === "compacted" ? compactedC : row.it.kind === "artifact" ? artifactC : noteC
            property var it: row.it
          }
        }
      }

      Repeater {   // follow-ups the model does not have yet
        model: root.c?.follows ?? []
        delegate: Column {
          id: fu
          required property var modelData
          width: msgs.width
          spacing: 2
          Item {
            id: fb
            anchors.right: parent.right
            width: Math.min(parent.width - 60, ft.implicitWidth + 24)
            height: ft.implicitHeight + 16
            Shape {
              anchors.fill: parent
              preferredRendererType: Shape.CurveRenderer
              ShapePath {
                strokeColor: root.t.accent; strokeWidth: 1; strokeStyle: ShapePath.DashLine; dashPattern: [4, 3]
                fillColor: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.06)
                PathRectangle { x: 0.5; y: 0.5; width: fb.width - 1; height: fb.height - 1; radius: 12 }
              }
            }
            Text { id: ft; x: 12; y: 8; width: parent.width - 24; wrapMode: Text.Wrap
              textFormat: Text.PlainText; text: fu.modelData.text.replace(/^\[from Main\] /, "from Main: ") + (fu.modelData.attachments.length ? "\n[screenshot ×" + fu.modelData.attachments.length + "]" : "")
              font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg }
          }
          Row {
            anchors.right: parent.right
            spacing: 8
            Small { anchors.verticalCenter: parent.verticalCenter; width: implicitWidth; wrapMode: Text.NoWrap; text: "Sends at the next step"; color: root.t.accent }
            IconBtn { code: 0xF0156; tip: "Take back this follow-up"; onClicked: root.c.unfollow(fu.modelData.id) }   // close
          }
        }
      }
    }
  }
  Component {
    id: userC
    Item {
      id: uc
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      height: ub.y + ub.height
      Text { id: by; anchors.right: parent.right; visible: !!uc.it.from
        text: "from " + (!root.manager && root.projectName ? root.projectName : uc.it.from ?? ""); font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
      Rectangle {
        id: ub
        y: by.visible ? by.implicitHeight + 2 : 0
        anchors.right: parent.right
        width: Math.min(parent.width - 60, ut.implicitWidth + 24)
        height: ut.implicitHeight + 16
        radius: root.t.radiusLg ?? 12
        color: root.card
        border.color: root.ink(0.06)
        Text { id: ut; x: 12; y: 8; width: parent.width - 24; wrapMode: Text.Wrap
          textFormat: Text.PlainText; text: uc.it.text + (uc.it.images ? "\n[screenshot ×" + uc.it.images + "]" : "")
          font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg }
      }
    }
  }
  // A thread Main started (design doc: thread cards): its state, its report, and its open card
  Component {
    id: threadC
    Rectangle {
      id: tcard
      readonly property var it: parent?.it ?? ({})
      readonly property var chat: root.st?.chats.find(x => x.conversation === it.id) ?? null
      readonly property var record: root.st?.threads.find(x => x.id === it.id) ?? root.st?.projects.find(x => x.id === it.id) ?? null
      readonly property string state_: root.st ? root.st.stateOf(it.id) : ""
      readonly property bool gone: !chat && !record
      readonly property var ask: chat?.approval ?? null
      readonly property string report: chat?.busy ? "" : record?.report || (chat?.items.slice().reverse().find(x => x.kind === "assistant")?.text ?? "")
      width: parent?.width ?? 0
      height: tcol.implicitHeight + 16
      radius: root.t.radiusMd ?? 10
      color: tcard.ask ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.08) : root.ink(0.035)
      border.color: tcard.ask ? root.t.accent : root.ink(0.06)
      Column {
        id: tcol
        x: 12; y: 8; width: parent.width - 24
        spacing: 6
        Item {
          width: tcol.width; height: ttl.implicitHeight
          Text { id: ttl; width: parent.width - sts.implicitWidth - 8; elide: Text.ElideRight; textFormat: Text.PlainText; text: tcard.it.title ?? ""
            font.family: root.t.font; font.pixelSize: root.body; font.weight: Font.DemiBold; color: root.t.fg }
          Text { id: sts; anchors.right: parent.right; text: tcard.gone ? (String(tcard.it.id).startsWith("p-") ? "Archived" : "Deleted") : tcard.state_; font.family: root.t.font; font.pixelSize: root.small
            color: tcard.state_ === "Working" || tcard.state_ === "Waiting for you" ? root.t.accent : tcard.state_ === "Failed" ? root.warn : root.t.fgDim }
        }
        Small { visible: tcard.state_ === "Working" && text !== ""; font.pixelSize: root.small; width: tcol.width; wrapMode: Text.NoWrap; elide: Text.ElideRight; text: tcard.chat?.statusText ?? "" }
        Small { visible: !!tcard.report; font.pixelSize: root.small; maximumLineCount: 3; elide: Text.ElideRight; text: tcard.report }
        Small { visible: !!tcard.ask; color: root.t.fg; font.family: root.t.mono; font.pixelSize: root.small; wrapMode: Text.WrapAnywhere
          text: !tcard.ask ? "" : tcard.ask.shell ? tcard.ask.command : tcard.ask.web ? tcard.ask.web.url : tcard.ask.file ? tcard.ask.file.path : tcard.ask.name + " " + tcard.ask.args }
        Flow {
          width: tcol.width; spacing: 8
          visible: !tcard.gone
          // only what is shown whole can be allowed from here: a change to files is read in the thread
          readonly property bool quick: !!tcard.ask && !tcard.ask.file && !tcard.ask.shell?.apply && !(tcard.ask.shell?.writes?.length)
          Btn { visible: parent.quick; height: 26; primary: true; label: tcard.ask?.web ? "Open page" : "Allow"; onClicked: tcard.chat.approve(true) }
          Btn { visible: !!tcard.ask; height: 26; label: "Cancel"; onClicked: tcard.chat.approve(false) }
          Btn { height: 26; label: root.st.projects.some(p => p.id === tcard.it.id) ? "Open project" : "Open thread"; onClicked: root.st.openThread(tcard.it.id) }
          Btn { visible: tcard.state_ === "Working" || tcard.state_ === "Queued"; height: 26; label: "Stop"; onClicked: tcard.chat.stop() }
        }
      }
    }
  }
  Component {
    id: asstC
    Column {
      id: ac
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      spacing: 2
      readonly property var segs: F.segments(ac.it.text ?? "")
      Repeater {
        model: ac.segs.length
        delegate: Loader {
          id: sl
          required property int index
          readonly property var seg: ac.segs[index] ?? ({ code: false, text: "" })
          width: ac.width
          sourceComponent: seg.code ? codeBlockC : mdC
        }
      }
      Text {   // which model and provider answered (only for replies made since profiles exist)
        visible: !!ac.it.via
        textFormat: Text.PlainText; text: ac.it.via ?? ""
        font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fgDim
      }
    }
  }
  Component {
    id: mdC
    Column {
      id: md
      readonly property var seg: parent?.seg ?? ({ text: "" })
      width: parent?.width ?? 0
      Repeater {   // a new Text for each change: Qt drops the space between paragraphs when Markdown is set a second time
        // a single newline is a line break here, not a space (models write "five lines" with plain newlines)
        model: [F.noImages(md.seg.text).replace(/([^\n])\n(?!\n)/g, "$1  \n")]
        Text {
          required property string modelData
          width: md.width
          rightPadding: 16
          wrapMode: Text.Wrap
          textFormat: Text.MarkdownText
          text: modelData
          font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg
          onLinkActivated: link => Qt.openUrlExternally(link)
        }
      }
    }
  }
  Component {
    id: codeBlockC
    Rectangle {
      id: cb
      readonly property var seg: parent?.seg ?? ({ text: "", lang: "" })
      // colored only once the closing ``` has arrived (a block still streaming stays plain)
      readonly property string colored: hl.html
      Hl { id: hl; code: cb.seg.text; lang: cb.seg.lang ?? ""; want: !!cb.seg.closed }
      width: parent?.width ?? 0
      height: ccol.implicitHeight + 16
      radius: root.t.radiusMd ?? 10
      color: root.ink(0.035)
      border.color: root.ink(0.06)
      Column {
        id: ccol
        x: 12; y: 8; width: parent.width - 24
        spacing: 4
        Item {
          width: ccol.width; height: cbtn.height
          Text { anchors.verticalCenter: parent.verticalCenter; textFormat: Text.PlainText; text: cb.seg.lang ?? ""
            font.family: root.t.mono; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.fgDim }
          Btn { id: cbtn; anchors.right: parent.right; label: "Copy"; height: 24; onClicked: root.st.copyText(cb.seg.text) }
        }
        TextEdit {   // allow-raw: read-only selectable text (plugins can't use irori's Field)
          width: ccol.width
          readOnly: true
          selectByMouse: true
          wrapMode: TextEdit.WrapAnywhere
          textFormat: cb.colored ? TextEdit.RichText : TextEdit.PlainText
          text: cb.colored || cb.seg.text
          font.family: root.t.mono; font.pixelSize: root.small; color: root.t.fg
          selectionColor: root.t.accent; selectedTextColor: root.t.onAccent
        }
      }
    }
  }
  Component {
    id: thinkC
    Column {
      readonly property var it: parent?.it ?? ({})
      readonly property bool open: !!root.openTools[it.uid]   // kept by uid: it may move into a group
      readonly property real place: parent?.place ?? 0
      property real lastPlace: 0
      onPlaceChanged: { if (flick.anchor === it.uid) flick.shift(lastPlace, place, height); lastPlace = place; }
      width: parent?.width ?? 0
      spacing: 4
      id: th
      Text {
        text: (th.open ? "▾ " : "▸ ") + "Thinking" + (th.it.text ? "" : "…")
        font.family: root.t.font; font.pixelSize: root.small; color: root.t.fgDim
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.toggleTool(th.it.uid)
          Fb {} }
      }
      Small { visible: th.open; text: th.it.text; font.pixelSize: root.small }
    }
  }
  function size(b) { return b < 1024 ? b + " B" : b < 1048576 ? Math.round(b / 1024) + " KB" : (b / 1048576).toFixed(1) + " MB"; }
  function askAbout(a) {
    root.st.newThread(); view = "chat";
    input.text = "About the artifact " + root.st.vault.folder + "/" + a.name + (a.file === a.name ? "" : "/" + a.file) + ": ";
    input.cursorPosition = input.length; input.forceActiveFocus();
  }
  component ArtifactBox: Rectangle {
    id: ab
    property string name
    property bool full: false   // the list's row: ask and delete too
    readonly property var a: root.st?.artifact(name) ?? null
    width: parent?.width ?? 0
    height: abc.implicitHeight + 20; radius: root.t.radiusMd ?? 12
    color: root.card; border.color: root.ink(0.1)
    Component.onCompleted: root.st?.loadVault()
    Column {
      id: abc
      x: 12; y: 10; width: parent.width - 24; spacing: 6
      Small { text: ab.name; color: root.t.fg; font.weight: Font.DemiBold; wrapMode: Text.NoWrap; elide: Text.ElideRight }
      Small { wrapMode: Text.NoWrap; elide: Text.ElideRight; font.pixelSize: root.t.textXs
        text: ab.a ? ab.a.file + " · " + root.size(ab.a.size) + " · " + Qt.formatDateTime(new Date(ab.a.at * 1000), "d MMM hh:mm") : "Not in the folder any more" }
      Small { visible: !!ab.a && root.st.vault.browser === false; color: root.warn; text: "Can't open pages offline: no Chromium-based browser was found." }
      Flow {
        visible: !!ab.a; width: parent.width; spacing: 6
        Btn { label: "Open"; primary: true; onClicked: root.st.vaultRun("artifact-open", ab.name) }
        Btn { visible: !!ab.a?.previous; label: "Previous version"; onClicked: root.st.vaultRun("artifact-previous", ab.name) }
        Btn { visible: ab.full; label: "Ask about it"; onClicked: root.askAbout(ab.a) }
        Btn { visible: ab.full; label: "Delete"; onClicked: root.st.deleteArtifact(ab.name) }
        Btn { label: "Show folder"; onClicked: root.st.showArtifact(ab.name) }
        Btn { visible: !ab.full; label: "All artifacts ›"; onClicked: root.toggleView("artifacts") }
      }
    }
  }
  Component {
    id: artifactC
    ArtifactBox { name: parent?.it?.name ?? "" }
  }
  Component {
    id: groupC
    Column {
      id: grp
      readonly property var it: parent?.it ?? ({})
      readonly property var rows: it.rows ?? []
      readonly property var calls: rows.filter(r => r.kind === "tool")
      // too new to show (Chat.unfresh); one at a card shows at once
      function early(r) { return r.kind === "tool" && r.ok === undefined && !!r.fresh && r.phase !== "asking"; }
      readonly property bool open: calls.length < 2 || !!root.openGroups[it.uid]
      property var held: []   // what was shown when a card opened: it stays, so nothing moves above the card
      readonly property bool hasCard: rows.some(r => root.openTools[r.uid])
      onHasCardChanged: held = hasCard ? [...shownRows.values] : []
      readonly property real rowY: parent?.parent?.y ?? 0
      readonly property int counted: calls.filter(r => r.name !== "run_code").length   // the program itself isn't counted
      readonly property int steps: new Set(calls.map(r => r.step).filter(n => n)).size   // rounds of the model
      readonly property int failed: calls.filter(r => r.ok === false || ["declined", "blocked"].includes(r.why?.by)).length
      // not finished: at a card, queued or running; a program counts only while none of its calls is open
      readonly property int waiting: calls.filter(r => r.ok === undefined && !early(r) && !rows.some(o => o.of === r.id && o.ok === undefined && !early(o))).length
      readonly property bool running: calls.some(r => r.ok === undefined && !early(r))
      width: parent?.width ?? 0
      Item {
        visible: grp.calls.length > 1
        width: grp.width
        height: visible ? Math.max(24, root.body * 2) : 0
        Text {
          id: gm
          anchors.verticalCenter: parent.verticalCenter
          text: grp.running ? "…" : grp.failed ? "✕" : "✓"
          color: grp.failed ? root.warn : root.t.accent
          font.pixelSize: root.body
        }
        Text {
          x: gm.width + 8; width: grp.width - x; elide: Text.ElideRight
          anchors.verticalCenter: parent.verticalCenter
          text: (grp.counted ? grp.counted + (grp.counted > 1 ? " tool calls" : " tool call") : grp.running ? "Running code" : "Ran code")
            + (grp.steps ? " on " + grp.steps + (grp.steps > 1 ? " steps" : " step") : "") + (grp.waiting ? " · " + grp.waiting + " waiting" : "") + (grp.failed ? " · " + grp.failed + " failed" : "")
            + (grp.open ? "  ▾" : "  ▸")
          font.family: root.t.font; font.pixelSize: root.body; font.weight: Font.Medium; color: root.t.fg
        }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor   // allow-raw: group header toggle
          onClicked: root.toggleGroup(grp.it.uid)
            Fb {} }
      }
      Repeater {
        model: ScriptModel {   // closed: unfinished calls and open cards, and the programs of the shown ones
          id: shownRows
          values: {
            const shown = grp.rows.filter(r => !grp.early(r) && (grp.open || (r.kind === "tool" && r.ok === undefined) || root.openTools[r.uid] || grp.held.includes(r.uid)));
            return grp.rows.filter(r => shown.includes(r) || shown.some(o => o.of && o.of === r.id)).map(r => r.uid);
          }
        }
        delegate: Loader {
          required property var modelData
          readonly property var now: root.byUid[modelData]
          property var it: null
          onNowChanged: if (now && now !== it) it = now
          readonly property real place: grp.rowY + y
          width: grp.width
          sourceComponent: !it ? null : it.kind === "reasoning" ? thinkC : toolC
        }
      }
    }
  }
  Component {
    id: toolC
    Column {
      id: tc
      readonly property var it: parent?.it ?? ({})
      readonly property bool open: !!root.openTools[it.uid]
      readonly property real place: parent?.place ?? 0
      property real lastPlace: 0
      onPlaceChanged: { if (flick.anchor === it.uid) flick.shift(lastPlace, place, height); lastPlace = place; }
      onHeightChanged: if (open && flick.anchor === it.uid) flick.show(place, height)
      readonly property var names: ({ look_screen: "Looked at the screen", run_code: "Ran code", irori__windows: "Read the window list", irori__clipboard_read: "Read the clipboard",
        irori__now_playing: "Checked what is playing", irori__status: "Checked the desktop state", irori__volume_set: "Changed the volume",
        active_window: "Checked the active window", list_windows: "Read the window list",
        read_clipboard: "Read the clipboard", now_playing: "Checked what is playing", web_search: "Searched the web", web_fetch: "Read a web page",
        save_memory: "Saved a memory", start_thread: "Started a thread", message_thread: "Sent to a thread", read_thread: "Read a thread", update_memory: "Updated a memory", delete_memory: "Deleted a memory", search_memory: "Searched memories" })
      readonly property bool open_: it.ok === undefined && (root.c?.busy ?? false)
      property int secs: 0
      Timer { running: tc.open_ && tc.it.phase === "running" && tc.it.name !== "run_code"; repeat: true; interval: 1000; triggeredOnStart: true
        onTriggered: tc.secs = Math.round((Date.now() - (tc.it.since ?? Date.now())) / 1000) }
      // what an unfinished call is waiting for
      readonly property string state_: {
        if (!open_ || it.judging) return "";
        if (it.phase === "asking") return "Waiting for you";
        if (it.phase === "queued") return "Queued";
        if (it.name === "run_code") {
          const sub = root.c.items.filter(r => r.of === it.id);
          return sub.length ? sub.filter(r => r.ok !== undefined).length + " of " + sub.length + " done" : "";
        }
        return secs >= 3 ? "Running · " + (secs < 60 ? secs + " s" : Math.floor(secs / 60) + " min " + secs % 60 + " s") : "";
      }
      width: parent?.width ?? 0
      Item {   // a Row places its children itself, so the click area sits over it instead of inside
        width: tc.width
        height: tr.height
      Row {
        id: tr
        x: tc.it.sub ? 20 : 0
        spacing: 8
        height: Math.max(24, root.body * 2)
        Text {
          anchors.verticalCenter: parent.verticalCenter
          // a discarded run ended fine, but the user or the reviewer refused it
          readonly property bool no: tc.it.ok === false || ["declined", "blocked"].includes(tc.it.why?.by)
          text: tc.it.ok === undefined ? "…" : no ? "✕" : "✓"
          color: no ? root.warn : root.t.accent
          font.pixelSize: root.body
        }
        Text {
          anchors.verticalCenter: parent.verticalCenter
          width: tc.width - 30 - tr.x - nm.implicitWidth - (jt.visible ? jt.width + 8 : 0) - (sr.visible ? sr.width + 8 : 0) - (stopBtn.visible ? stopBtn.width + 8 : 0)
          elide: Text.ElideRight; textFormat: Text.PlainText
          text: {   // past tense only once it is done
            const f = root.st.fileLabel(tc.it);
            if (f) return f;
            const n = (tc.it.name ?? "").replace(/^agent__/, "");
            if (!tc.open_) return tc.names[n] ?? n;
            if (n === "run_code") return "Running code";
            if (tc.it.phase === "running") return root.st.describe(n, JSON.parse(tc.it.args || "{}"));
            return n === "irori__volume_set" ? "Change the volume" : n === "web_fetch" ? "Read a web page" : n.replace("__", ".");
          }
          font.family: root.t.font; font.pixelSize: root.body; color: root.t.fgDim
        }
        Rectangle {   // who let it run (design doc: why a call was allowed); a declined row has its ✕ only
          id: jt
          readonly property string by: tc.it.judging ? "judging" : tc.it.why?.by ?? (tc.it.judge ? "judge" : "")
          readonly property var p: (tc.it.why?.judge ?? tc.it.judge)?.p ?? null
          readonly property color a: root.t.accent
          readonly property bool reviewed: (tc.it.why?.judge ?? tc.it.judge)?.stage === "review"
          visible: by !== "" && by !== "declined"
          anchors.verticalCenter: parent.verticalCenter
          width: visible ? jl.implicitWidth + 12 : 0; height: jl.implicitHeight + 2; radius: 5
          color: by === "blocked" ? Qt.rgba(root.warn.r, root.warn.g, root.warn.b, 0.15) : by === "judge" ? a : by === "you" || by === "judging" ? Qt.rgba(a.r, a.g, a.b, 0.15) : by === "isolated" || by === "artifact" ? root.ink(0.08) : "transparent"
          border.width: by === "allowed" ? 1 : 0; border.color: root.ink(0.18)
          Text { id: jl; anchors.centerIn: parent; font.family: root.t.font; font.pixelSize: root.t.textXs
            color: jt.by === "blocked" ? root.warn : jt.by === "judge" ? (root.t.onAccent ?? "white") : jt.by === "you" || jt.by === "judging" ? jt.a : root.t.fgDim
            text: jt.by === "judging" ? "judging…" : jt.by === "blocked" ? "Blocked" : jt.by === "judge" ? (jt.reviewed ? "Reviewer" : "Judge")
              : jt.by === "you" ? "You" : jt.by === "isolated" ? "Isolated" : jt.by === "artifact" ? "Artifact" : "Allowed" }
        }
        Text { id: sr; visible: tc.state_ !== ""; anchors.verticalCenter: parent.verticalCenter; text: tc.state_
          font.family: root.t.font; font.pixelSize: root.small; color: tc.it.phase === "asking" ? root.t.accent : root.t.fgDim }
        Text { id: nm; anchors.verticalCenter: parent.verticalCenter; textFormat: Text.PlainText; text: (tc.it.sub ? "└ " : "") + tc.it.name
          font.family: root.t.mono; font.pixelSize: root.small; color: root.t.fgDim }
      }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.toggleTool(tc.it.uid)
          Fb {} }   // allow-raw: row toggle
        Btn { id: stopBtn; visible: tc.open_ && tc.it.phase === "running" && /run_shell$/.test(tc.it.name) && tc.secs >= 3   // over the row toggle
          anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; height: 22; label: "Stop"; onClicked: root.c.stopCall(tc.it.id) }
      }
      Loader { active: tc.open; visible: active; width: tc.width; sourceComponent: detailC
        property var it: tc.it }
    }
  }
  // A tool call's detail card (design doc: tool call detail card): arguments and result,
  // pretty-printed, selectable, Copy; made only while its row is open.
  Component {
    id: detailC
    Rectangle {
      id: dc
      readonly property var it: parent?.it ?? ({})
      property bool all: false
      function pretty(s) {
        if (s === undefined || s === null || s === "") return "";
        try { return JSON.stringify(JSON.parse(s), null, 2); } catch (x) { return String(s); }
      }
      readonly property var argv: { try { return JSON.parse(it.args ?? "{}"); } catch (x) { return null; } }
      // run_code shows its code, run_shell its command line and input, the rest formatted JSON
      readonly property string argText: it.name === "run_code" && typeof argv?.code === "string" ? argv.code
        : it.name === "run_shell" && typeof argv?.command === "string" ? "$ " + argv.command + (argv.cwd ? "\n(in " + argv.cwd + ")" : "") + (typeof argv.stdin === "string" && argv.stdin ? "\n\nInput:\n" + argv.stdin : "")
        : pretty(it.args)
      // run_code's console output is one escaped string in the JSON: show it as the lines it printed
      function resultText(s) {
        let v = null;
        try { v = JSON.parse(s); } catch (x) { return pretty(s); }
        if (typeof v?.log !== "string") return pretty(s);
        const rest = Object.assign({}, v); delete rest.log;
        return v.log.replace(/\n$/, "") + (Object.keys(rest).length ? "\n" + JSON.stringify(rest, null, 2) : "");
      }
      // write_file / edit_file: what they asked to change, as a diff
      readonly property var change: {
        const cut = (s, sign) => String(s ?? "").replace(/\n$/, "").split("\n").map(l => sign + l);
        if (/(^|__)write_file$/.test(it.name)) return cut(argv?.content, "+");
        if (/(^|__)edit_file$/.test(it.name) && Array.isArray(argv?.edits))
          return argv.edits.reduce((o, e, i) => o.concat(i ? ["⋯"] : [], cut(e.old, "-"), e.new ? cut(e.new, "+") : []), []);
        return null;
      }
      Hl { id: dh; code: dc.argText; lang: "js"; want: dc.it.name === "run_code" && typeof dc.argv?.code === "string" }
      readonly property var lines: resultText(it.result).split("\n")
      readonly property bool folded: lines.length > 12
      readonly property string resText: all || !folded ? lines.join("\n") : lines.slice(0, 12).join("\n")
      width: parent?.width ?? 0
      height: dcol.implicitHeight + 16
      radius: root.t.radiusMd ?? 10
      color: root.ink(0.035)
      border.color: root.ink(0.06)
      component Head: Text { textFormat: Text.PlainText; font.family: root.t.font; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.fgDim }
      component Mono: TextEdit {   // allow-raw: read-only selectable text (plugins can't use irori's Field)
        width: dcol.width
        readOnly: true
        selectByMouse: true
        wrapMode: TextEdit.WrapAnywhere
        font.family: root.t.mono; font.pixelSize: root.small; color: root.t.fg
        selectionColor: root.t.accent; selectedTextColor: root.t.onAccent
      }
      Column {
        id: dcol
        x: 12; y: 8; width: parent.width - 24
        spacing: 6
        Item {
          width: dcol.width; height: cp.height
          Head { anchors.verticalCenter: parent.verticalCenter
            text: dc.it.name === "run_code" ? "Arguments · code" : dc.it.name === "run_shell" ? "Arguments · command" : dc.change ? "Change · " + (dc.argv?.path ?? "") : "Arguments" }
          Btn { id: cp; anchors.right: parent.right; label: "Copy"; height: 24; onClicked: root.st.copyTool(dc.it) }
        }
        Head {   // why it ran
          readonly property var w: dc.it.why ?? (dc.it.judge ? { by: "judge", judge: dc.it.judge } : null)
          readonly property var j: w?.judge ?? null
          readonly property string said: !j || j.error || j.stage ? "" : (j.p != null ? j.p * 100 >= root.st.judgeThreshold : j.safe) ? "Matches your request" : "Not sure you asked for this"
          visible: !!w; width: dcol.width; wrapMode: Text.Wrap
          text: !w ? "" : w.by === "judge" ? (j?.stage === "review" ? "Allowed by the reviewer · " + j.model + " · " + j.reason : "Allowed by the judge · " + (j?.model ?? "") + (said ? " · " + said : ""))
            : w.by === "blocked" ? "Blocked by the reviewer · " + (j?.model ?? "") + " · " + (j?.reason ?? "")
            : w.by === "allowed" ? "Allowed without asking · " + (w.note ?? "")
            : w.by === "artifact" ? (w.note ?? "")
            : w.by === "isolated" ? (w.note ?? "Ran in an isolated copy, changed nothing")
            : (w.note ?? (w.by === "you" ? "You approved it" : "You declined it")) + (said ? " · judge: " + said : j?.reason ? (j.stage === "check" ? " · " : " · reviewer: ") + j.reason : "")
        }
        Loader { active: !!dc.change; visible: active; width: dcol.width; sourceComponent: DiffView { lines: dc.change } }
        Mono { visible: !dc.change   // run_code's code is JS: colored once, the card exists only while open
          textFormat: dh.html ? TextEdit.RichText : TextEdit.PlainText
          text: dh.html || dc.argText || "(none)" }
        Head { text: "Result" + (dc.it.images ? " · image ×" + dc.it.images : "") }
        Mono { text: dc.it.ok === undefined ? (dc.it.phase === "asking" ? "(waiting for you)" : "(running…)") : dc.resText || "(empty)"; color: dc.it.ok === false ? root.warn : root.t.fg }
        Text { visible: dc.folded; text: dc.all ? "Show less" : "Show all (" + dc.lines.length + " lines)"
          font.family: root.t.font; font.pixelSize: root.small; color: root.t.accent
          MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: dc.all = !dc.all
            Fb {} } }   // allow-raw: inline link
      }
    }
  }
  Component {
    id: planC
    Rectangle {
      id: pc
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      height: pcol.implicitHeight + 16
      radius: root.t.radiusMd ?? 10
      color: root.ink(0.035)
      border.color: root.ink(0.06)
      Column {
        id: pcol
        x: 12; y: 8; width: parent.width - 24
        spacing: 2
        Text { text: "Plan"; font.family: root.t.font; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.fgDim }
        Repeater {
          model: pc.it.steps ?? []
          delegate: Row {
            id: ps
            required property var modelData
            readonly property string stage: modelData.status ?? "todo"
            spacing: 8
            Text { width: root.body; text: ps.stage === "done" ? "✓" : ps.stage === "doing" ? "◐" : "○"
              font.family: root.t.mono; font.pixelSize: root.body; color: ps.stage === "doing" ? root.t.accent : root.t.fgDim }
            Text { width: pcol.width - root.body - 8; wrapMode: Text.Wrap; textFormat: Text.PlainText; text: ps.modelData.text ?? ""
              font.family: root.t.font; font.pixelSize: root.body; font.strikeout: ps.stage === "done"
              font.weight: ps.stage === "doing" ? Font.Medium : Font.Normal
              color: ps.stage === "doing" ? root.t.accent : ps.stage === "done" ? root.t.fgDim : root.t.fg }
          }
        }
      }
    }
  }
  Component {
    id: reportC   // heading over a progress report, so it does not read as the final answer
    Row {
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      spacing: 8
      Text { id: rep; text: "Progress · step " + (it.step ?? ""); font.family: root.t.font; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.accent }
      Rectangle { width: parent.width - rep.implicitWidth - 8; height: 1; anchors.verticalCenter: rep.verticalCenter
        color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.25) }
    }
  }
  Component {
    id: handoverC   // where the AI cleared its context: a divider, and the notes it went on from
    Column {
      id: hc
      readonly property var it: parent?.it ?? ({})
      readonly property bool open: root.openTools[it.uid] === true
      width: parent?.width ?? 0
      spacing: 6
      Row {
        width: parent.width
        spacing: 8
        Text { id: moved; width: Math.min(implicitWidth, parent.width - 24); elide: Text.ElideMiddle
          textFormat: Text.PlainText; text: "Moved to " + (hc.it.folder ?? "") + " · fresh context"; font.family: root.t.font; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.accent }
        Rectangle { width: Math.max(0, parent.width - moved.width - 8); height: 1; anchors.verticalCenter: moved.verticalCenter
          color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.25) }
      }
      Rectangle {
        width: parent.width
        height: notes.implicitHeight + 16
        radius: root.t.radiusMd ?? 10
        color: root.ink(0.05)
        Column {
          id: notes
          x: 10; y: 8
          width: parent.width - 20
          spacing: 4
          Text { text: "Handover " + (hc.open ? "▾" : "▸"); font.family: root.t.font; font.pixelSize: root.small; color: root.t.fgDim }
          Text { visible: hc.open; width: parent.width; wrapMode: Text.Wrap; textFormat: Text.PlainText; text: hc.it.text ?? ""; font.family: root.t.font; font.pixelSize: root.small; color: root.t.fg }
        }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.toggleTool(hc.it.uid)
          Fb {} }
      }
    }
  }
  Component {
    id: compactedC   // where the old part was summarized: the messages above stay on screen
    Column {
      id: cc
      readonly property var it: parent?.it ?? ({})
      readonly property bool open: root.openTools[it.uid] === true
      onHeightChanged: if (open && flick.anchor === it.uid) flick.show(parent?.parent?.y ?? 0, height)
      function k(n) { return n >= 1000 ? Math.round(n / 1000) + "K" : String(n); }
      width: parent?.width ?? 0
      spacing: 6
      Item {
        width: parent.width; height: head.implicitHeight
        Text { id: head; width: parent.width; elide: Text.ElideRight
          textFormat: Text.PlainText; text: "Compacted · " + cc.k(cc.it.before ?? 0) + " to " + cc.k(cc.it.after ?? 0) + " tokens · " + (cc.open ? "Hide summary" : "Show summary")
          font.family: root.t.font; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.accent }
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.toggleTool(cc.it.uid)
          Fb {} }   // allow-raw: divider toggle
      }
      Rectangle { width: parent.width; height: 1; color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.25) }
      Text { visible: cc.open; width: parent.width; wrapMode: Text.Wrap; textFormat: Text.PlainText; text: cc.it.text ?? ""
        font.family: root.t.font; font.pixelSize: root.small; color: root.t.fg }
    }
  }
  Component {
    id: askedC   // a question between two chats, drawn in both
    Rectangle {
      id: qc
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      height: qcol.implicitHeight + 16
      radius: root.t.radiusMd ?? 10
      color: root.ink(0.035)
      border.color: root.ink(0.06)
      Column {
        id: qcol
        x: 12; y: 8; width: parent.width - 24
        spacing: 6
        Small { width: qcol.width; font.pixelSize: root.small; font.weight: Font.DemiBold; text: qc.it.from ? "Asked by " + qc.it.from : "Asked " + (qc.it.to ?? "") }
        Small { width: qcol.width; color: root.t.fg; text: qc.it.question ?? "" }
        Small { width: qcol.width; text: qc.it.answer ?? "" }
        Btn { visible: !qc.it.from && (qc.it.id === "main" || (root.st?.projects ?? []).some(p => p.id === qc.it.id)); height: 26; label: "Open " + (qc.it.to ?? "")
          onClicked: qc.it.id === "main" ? root.st.openMain() : root.st.openProject(qc.it.id) }
      }
    }
  }
  Component {
    id: noteC
    Text {
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      wrapMode: Text.Wrap
      textFormat: Text.PlainText; text: it.text ?? ""
      font.family: root.t.font; font.pixelSize: root.small
      color: it.kind === "error" ? root.warn : root.t.fgDim
    }
  }

  // the text piped into a command, on its card: size and first lines, all of it on request
  Component {
    id: inputC
    Column {
      id: inp
      readonly property string text: root.c?.approval?.stdin ?? ""
      // long lines are cut into pieces so the list only lays out what it shows
      readonly property var lines: {   // no flatMap in QML's JS
        const out = [];
        for (const l of text.replace(/\n$/, "").split("\n")) out.push(...(l.match(/.{1,500}/g) ?? [""]));
        return out;
      }
      property bool all: false
      onTextChanged: all = false   // the next card starts folded
      spacing: 4
      Small { color: root.t.fgDim; font.weight: Font.DemiBold; text: "INPUT · " + (unescape(encodeURIComponent(inp.text)).length / 1024).toFixed(1) + " KB" }
      Small { visible: !inp.all; width: inp.width; wrapMode: Text.WrapAnywhere; textFormat: Text.PlainText; font.family: root.t.mono; color: root.t.fg
        text: inp.lines.slice(0, 5).join("\n") }
      ListView {
        visible: inp.all; width: inp.width; height: visible ? Math.min(contentHeight, 220) : 0; clip: true
        boundsBehavior: Flickable.StopAtBounds
        model: inp.all ? inp.lines : []
        delegate: Small { required property string modelData; width: inp.width; wrapMode: Text.WrapAnywhere; textFormat: Text.PlainText; font.family: root.t.mono; color: root.t.fg; text: modelData }
      }
      Btn { visible: inp.lines.length > 5; height: 26; label: inp.all ? "Show less" : "Show all " + inp.lines.length + " lines"; onClicked: inp.all = !inp.all }
    }
  }

  // approval card (tall diffs scroll inside, so the card never pushes the input out of the panel)
  Rectangle {
    visible: root.view === "chat" && !!root.c?.approval
    width: parent.width
    height: Math.min(ask.implicitHeight + 24, 380)
    radius: root.t.radiusLg ?? 12
    color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.08)
    border.color: root.t.accent
    Flickable {
      id: askScroll
      x: 12; y: 12; width: parent.width - 24; height: parent.height - 24
      contentWidth: width; contentHeight: ask.implicitHeight
      clip: true; interactive: contentHeight > height
      boundsBehavior: Flickable.StopAtBounds
      Column {
        id: ask
        width: parent.width
        spacing: 8
        readonly property var sh: root.c?.approval?.shell ?? null
        readonly property var apply: ask.sh?.apply ?? null
        readonly property var file: root.c?.approval?.file ?? null
        readonly property var web: root.c?.approval?.web ?? null
        readonly property string fileName: String(file?.path ?? "").split("/").pop()
        readonly property int total: (root.c?.approvalsDone ?? 0) + (root.c?.approvals.length ?? 0)
        Text { width: ask.width; wrapMode: Text.WrapAnywhere; textFormat: Text.PlainText   // a file name may hold markup
          text: (ask.total > 1 ? (root.c.approvalsDone + 1) + " of " + ask.total + " · " : "") + (ask.file ? (ask.file.created ? "Create " : "Apply changes to ") + ask.fileName + "?" : ask.apply ? "Apply " + ask.apply.length + " change" + (ask.apply.length === 1 ? "" : "s") + "?" : ask.sh ? "Run this command?" : ask.web ? "Open this page?" : "Run this?"); font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; color: root.t.accent }
        Small { color: root.t.fg; font.family: root.t.mono
          wrapMode: Text.WrapAnywhere; textFormat: Text.PlainText
          text: ask.file ? ask.file.path + "   +" + ask.file.added + (ask.file.removed ? " −" + ask.file.removed : "")
            : ask.sh ? root.c.approval.command : ask.web ? ask.web.url : (root.c?.approval?.name ?? "") + " " + (root.c?.approval?.args ?? "") }
        Loader { active: !!root.c?.approval?.stdin; visible: active; width: ask.width; sourceComponent: inputC }
        Small { visible: !!ask.sh?.curl; width: ask.width; wrapMode: Text.Wrap; color: root.t.fgDim; text: "curl can send what this chat has read to any address, so it always asks." }
        Small { visible: !!ask.web; color: root.t.fgDim; text: "This chat has read from your PC. The address can carry what it read to this site." }
        Small { visible: !!ask.apply; color: root.t.fgDim; text: "It ran in an isolated copy. Nothing is written until you apply." }
        Small { visible: !!ask.file?.settings; color: root.warn; text: "irori's own settings: this can change what the AI may do without asking." }
        Loader { active: !!ask.file; visible: active; width: ask.width
          property var file: ask.file
          sourceComponent: DiffView { lines: parent?.file?.diff ?? []; more: parent?.file?.more ?? 0
            onLinesChanged: all = false   // the next card starts folded
          } }
        Small { visible: !!ask.file; color: root.t.fgDim; text: "Nothing is written until you apply." }
        Repeater {   // what the isolated run wrote (first 20)
          model: (ask.apply ?? []).slice(0, 20)
          Small { required property var modelData; width: ask.width; wrapMode: Text.WrapAnywhere; font.family: root.t.mono; color: root.t.fg
            text: (modelData.kind === "created" ? "Created  " : modelData.kind === "deleted" ? "Deleted  " : "Changed  ") + modelData.path
              + (modelData.files != null ? "/  (" + modelData.files + (modelData.files === 1 ? " file)" : " files)") : "")
              + (modelData.kind === "deleted" ? "" : "  (" + (modelData.size < 1024 ? modelData.size + " B" : Math.round(modelData.size / 1024) + " KB") + ")") }
        }
        Small { visible: (ask.apply?.length ?? 0) > 20; color: root.t.fgDim; text: "…and " + ((ask.apply?.length ?? 0) - 20) + " more" }
        Small {   // why the judge didn't let it through
          readonly property var j: root.c?.approval?.judge ?? null
          readonly property bool fine: j?.p != null ? j.p * 100 >= root.st.judgeThreshold : j?.safe === true
          visible: !!j; color: root.warn; textFormat: Text.PlainText; wrapMode: Text.Wrap; width: parent.width
          text: !j ? "" : j.stage === "check" ? j.reason
            : j.stage === "review" ? "Reviewer: " + (j.error ?? j.reason)
            : j.error ? "Judge: " + j.error
            : "Judge: " + (fine ? "Matches your request." : "Not sure you asked for this.") }
        Small { visible: (ask.sh?.writes ?? []).length > 0; color: root.t.fg
          text: "Changes files or the system: " + (ask.sh?.writes ?? []).join(", ") }
        Flow {   // a long site name wraps
          width: parent.width; spacing: 8
          Btn { label: ask.apply || ask.file ? "Apply (Enter)" : ask.web ? "Open (Enter)" : "Run (Enter)"; primary: true; onClicked: root.c.approve(true) }
          Btn { visible: (ask.sh?.remember ?? []).length > 0; label: "Always allow " + (ask.sh?.remember ?? []).join(", "); onClicked: root.c.approveAlways() }
          Btn { visible: !!ask.web?.site; maxWidth: ask.width; label: "Always allow " + (ask.web?.site ?? ""); onClicked: root.c.approveSite() }
          Btn { label: ask.apply || ask.file ? "Discard (Esc)" : "Cancel (Esc)"; onClicked: root.c.approve(false) }
        }
      }
    }
  }

  // attachments + input
  Row {
    visible: root.view === "chat" && (root.c?.attachments.length ?? 0) > 0
    spacing: 6
    Repeater {
      model: root.c?.attachments ?? []
      delegate: Rectangle {
        required property var modelData
        required property int index
        height: 24; radius: root.t.radiusSm ?? 6
        width: al.implicitWidth + 30
        color: root.ink(0.06)
        Text { id: al; x: 8; anchors.verticalCenter: parent.verticalCenter; text: "▭ " + parent.modelData.label
          font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg; elide: Text.ElideRight; width: Math.min(implicitWidth, 160) }
        Text { anchors.right: parent.right; anchors.rightMargin: 8; anchors.verticalCenter: parent.verticalCenter; text: "×"
          font.pixelSize: root.t.textSm; color: root.t.fgDim
          MouseArea { anchors.fill: parent; anchors.margins: -4; onClicked: root.c.detach(parent.parent.index)
            Fb {} } }
      }
    }
  }
  // status line: only while a turn runs; the Panel exists only while open, so these timers stop when it closes
  Rectangle {
    id: statusLine
    visible: root.view === "chat" && (root.c?.busy ?? false)
    width: parent.width
    height: Math.max(28, root.small * 2.4)
    radius: root.t.radiusSm ?? 8
    color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.08)
    property int frame: 0
    property int secs: 0
    readonly property var frames: ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
    Timer { running: statusLine.visible; repeat: true; interval: 90; onTriggered: statusLine.frame = (statusLine.frame + 1) % 10 }
    Timer { running: statusLine.visible; repeat: true; interval: 1000; triggeredOnStart: true
      onTriggered: statusLine.secs = Math.max(0, Math.round((Date.now() - (root.c?.startedAt ?? Date.now())) / 1000)) }
    Row {
      x: 10; width: parent.width - 20
      anchors.verticalCenter: parent.verticalCenter
      spacing: 8
      Text { id: spin; text: statusLine.frames[statusLine.frame]; font.family: root.t.mono; font.pixelSize: root.body; color: root.t.accent }
      Text { width: parent.width - spin.implicitWidth - meta.implicitWidth - 16; elide: Text.ElideRight
        anchors.verticalCenter: parent.verticalCenter
        textFormat: Text.PlainText; text: root.c?.statusText || "Thinking"; font.family: root.t.font; font.pixelSize: root.small; color: root.t.fg }
      Text { id: meta; anchors.verticalCenter: parent.verticalCenter
        readonly property int tk: root.c?.turnTokens ?? 0
        text: statusLine.secs + " s" + ((root.c?.stepN ?? 0) ? " · step " + root.c.stepN : "")
              + (tk ? " · " + (tk >= 1000 ? (tk / 1000).toFixed(1) + "k" : tk) : "")
        font.family: root.t.mono; font.pixelSize: root.small; color: root.t.fgDim }
    }
  }
  Rectangle {   // folder menu (the chip below toggles it)
    visible: root.view === "chat" && root.folderMenu
    width: parent.width; height: Math.min(fm.implicitHeight + 8, 300); radius: root.t.radiusMd ?? 10
    color: root.card; border.color: root.ink(0.1)
    Flickable {
      id: folderScroll
      x: 4; y: 4; width: parent.width - 8; height: parent.height - 8
      contentWidth: width; contentHeight: fm.implicitHeight
      clip: true; interactive: contentHeight > height
      boundsBehavior: Flickable.StopAtBounds
      Column {
        id: fm
        width: parent.width
        Small { leftPadding: 8; topPadding: 4; bottomPadding: 4; text: "Folder for this chat"; font.pixelSize: root.t.textXs }
        Repeater {
          model: [root.c?.folder ?? "~"].concat((root.c?.folderRecent ?? []).filter(f => f !== root.c?.folder && f !== "~")).concat(root.c?.folder !== "~" ? ["~"] : [])
          Rectangle {
            id: fo
            required property string modelData
            readonly property bool cur: modelData === root.c?.folder
            width: fm.width; height: 28; radius: root.t.radiusSm ?? 7
            color: cur ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.14) : (foma.containsMouse && !root.api?.feedback) ? root.ink(0.05) : "transparent"
            Text { x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; elide: Text.ElideMiddle
              textFormat: Text.PlainText; text: (fo.cur ? "✓ " : "") + fo.modelData
              font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: fo.cur ? Font.DemiBold : Font.Normal; color: root.t.fg }
            MouseArea { id: foma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor   // allow-raw: menu row
              onClicked: { root.c.loadFolder(fo.modelData); root.folderMenu = false; input.forceActiveFocus(); }
                Fb {} }
          }
        }
        Rectangle {
          width: fm.width; height: 28; radius: root.t.radiusSm ?? 7
          color: root.ink(0.04)
          TextInput {   // allow-raw: path field inside a plugin (irori's Field is not exported to plugins)
            id: fq
            x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; clip: true
            font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg
            Keys.onEscapePressed: e => { root.folderMenu = false; input.forceActiveFocus(); e.accepted = true; }
            onAccepted: { root.c.loadFolder(text); text = ""; }
            Text { visible: !fq.text; text: "Type a path, then Enter"; font: fq.font; color: root.t.fgDim }
          }
        }
        Small { visible: !!root.c?.folderError; leftPadding: 8; topPadding: 4; font.pixelSize: root.t.textXs; color: root.warn; text: root.c?.folderError ?? "" }
        Small { visible: (root.c?.folderFiles.length ?? 0) > 0; leftPadding: 8; topPadding: 8; bottomPadding: 2; font.pixelSize: root.t.textXs; text: "Instructions read" }
        Repeater {
          model: root.c?.folderFiles ?? []
          Small { required property var modelData; leftPadding: 8; width: fm.width; wrapMode: Text.NoWrap; elide: Text.ElideMiddle; font.pixelSize: root.t.textXs
            text: modelData.path + "  ·  " + (modelData.bytes / 1024).toFixed(1) + " KB" + (modelData.cut ? " (cut)" : "") }
        }
        Repeater {
          model: root.c?.folderSkipped ?? []
          Small { required property string modelData; leftPadding: 8; width: fm.width; font.pixelSize: root.t.textXs; color: root.warn; text: "Left out: " + modelData }
        }
      }
    }
  }
  Row {
    visible: root.view === "chat"
    width: parent.width
    spacing: 8
    Rectangle {   // the chat's current folder; click to change it (not while a turn runs)
      id: folderChip
      visible: !root.isMain
      width: Math.min(fct.implicitWidth + 16, parent.width - 140); height: 22; radius: root.t.radiusSm ?? 7
      color: (fma.containsMouse && !root.api?.feedback) || root.folderMenu ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.2) : Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.12)
      Text { id: fct; anchors.centerIn: parent; width: Math.min(implicitWidth, folderChip.width - 16); elide: Text.ElideMiddle
        textFormat: Text.PlainText; text: (root.c?.folder ?? "~") + (root.folderMenu ? " ▾" : " ▴"); font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
      MouseArea { id: fma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor   // allow-raw: chip toggle
        onClicked: { if (root.c.busy) return; root.folderMenu = !root.folderMenu; root.profMenu = false; if (root.folderMenu) root.c.loadFolder(root.c.folder); }
          Fb {} }
    }
    Small {
      readonly property int n: root.c?.folderFiles.length ?? 0
      width: 130; anchors.verticalCenter: parent.verticalCenter; wrapMode: Text.NoWrap; font.pixelSize: root.t.textXs
      text: n ? n + (n > 1 ? " instruction files" : " instruction file") : ""
    }
  }
  Row {
    visible: root.view === "chat"
    width: parent.width
    spacing: 6
    IconBtn { code: 0xF0379; tip: root.st?.blind ? "This model can't see images" : "Attach the screen (Ctrl+1)"; opacity: root.st?.blind ? 0.35 : 1; anchors.verticalCenter: parent.verticalCenter; onClicked: root.c.attach("screen") }   // monitor
    IconBtn { code: 0xF05B6; tip: root.st?.blind ? "This model can't see images" : "Attach the window (Ctrl+2)"; opacity: root.st?.blind ? 0.35 : 1; anchors.verticalCenter: parent.verticalCenter; onClicked: root.c.attach("window") }     // window-maximize
    Rectangle {
      width: parent.width - 3 * 32
      height: Math.max(34, input.contentHeight + 16)
      radius: root.t.radiusMd ?? 10
      color: root.card
      border.color: input.activeFocus ? root.t.accent : root.t.control ?? root.ink(0.12)
      TextEdit {   // allow-raw: multi-line chat input (irori's Field is one line)
        id: input
        x: 12; y: 8; width: parent.width - 24
        wrapMode: TextEdit.Wrap
        font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg
        selectByMouse: true
        onTextChanged: if (root.st) root.c.draft = text   // kept when the panel closes or moves to the bottom island
        Text { visible: !input.text && !input.preeditText; text: root.isMain ? "Ask Main…" : root.manager ? "Ask, or hand out work in " + root.projectName : (root.c?.items.length ?? 0) ? "Follow up…" : "Ask anything"
          font: input.font; color: root.t.fgDim }
        Keys.onPressed: e => root.key(e)
      }
    }
    IconBtn {
      anchors.verticalCenter: parent.verticalCenter
      // while a turn runs: stop, or send once there is something to send
      readonly property bool stops: (root.c?.busy ?? false) && !input.text && !input.preeditText && !(root.c?.attachments.length ?? 0)
      code: stops ? 0xF04DB : 0xF005D   // stop / arrow-up
      on: true
      onClicked: stops ? root.c.stop() : root.sendInput()
    }
  }
  Rectangle {   // model list (the chip below toggles it)
    visible: root.view === "chat" && root.profMenu
    width: 320; height: Math.min(pl.implicitHeight + 8, 320); radius: root.t.radiusMd ?? 10
    color: root.card; border.color: root.ink(0.1)
    Flickable {
      id: modelScroll
      x: 4; y: 4; width: parent.width - 8; height: parent.height - 8
      contentWidth: width; contentHeight: pl.implicitHeight
      clip: true; interactive: contentHeight > height
      boundsBehavior: Flickable.StopAtBounds
      Column {
        id: pl
        width: parent.width
        Small { leftPadding: 8; topPadding: 4; bottomPadding: 4; text: "Models (Ctrl+P: next)"; font.pixelSize: root.t.textXs }
        Rectangle {   // search, once the list is long
          visible: (root.st?.chatModels.length ?? 0) > 5
          width: pl.width; height: visible ? 28 : 0; radius: root.t.radiusSm ?? 7
          color: root.ink(0.04)
          TextInput {   // allow-raw: search field inside a plugin (irori's Field is not exported to plugins)
            id: pq
            x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; clip: true
            font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg
            Keys.onEscapePressed: e => { root.profMenu = false; input.forceActiveFocus(); e.accepted = true; }
            onAccepted: { const m = pl.shown[0]; if (m) { root.st.useModel(m.provider, m.id); root.profMenu = false; input.forceActiveFocus(); } }
            Text { visible: !pq.text; text: "Search"; font: pq.font; color: root.t.fgDim }
          }
        }
        readonly property var shown: (root.st?.chatModels ?? []).filter(m => {
          const words = pq.text.toLowerCase().split(/\s+/).filter(w => w);
          return words.every(w => (m.id + " " + m.provider).toLowerCase().includes(w));
        })
        Repeater {
          model: pl.shown
          Rectangle {
            id: po
            required property var modelData
            readonly property bool cur: modelData.provider === root.st.providerName && modelData.id === root.st.model
            readonly property bool sees: root.st.seesImages(modelData.id, modelData.provider) === true
            width: pl.width; height: 28; radius: root.t.radiusSm ?? 7
            color: cur ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.14) : (pma.containsMouse && !root.api?.feedback) ? root.ink(0.05) : "transparent"
            Icon { visible: po.sees; anchors.right: parent.right; anchors.rightMargin: 8; anchors.verticalCenter: parent.verticalCenter; code: 0xF06D0; color: root.t.accent }   // eye
            Text { x: 8; width: parent.width - 16 - (po.sees ? 22 : 0); anchors.verticalCenter: parent.verticalCenter; elide: Text.ElideRight
              text: (po.cur ? "✓ " : "") + po.modelData.id + "  ·  " + po.modelData.provider
              font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: po.cur ? Font.DemiBold : Font.Normal; color: root.t.fg }
            MouseArea { id: pma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
              onClicked: { root.st.useModel(po.modelData.provider, po.modelData.id); root.profMenu = false; input.forceActiveFocus(); }
                Fb {} }
          }
        }
        Small { visible: pl.shown.length === 0; leftPadding: 8; topPadding: 4; bottomPadding: 4; font.pixelSize: root.t.textXs
          text: (root.st?.chatModels.length ?? 0) ? "No match" : "No models switched on yet" }
        Rectangle {
          width: pl.width; height: 28; radius: root.t.radiusSm ?? 7
          color: (sma.containsMouse && !root.api?.feedback) ? root.ink(0.05) : "transparent"
          Small { x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; text: "Open settings…" }
          MouseArea { id: sma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
            onClicked: { root.profMenu = false; root.api.openSettings(); }
              Fb {} }
        }
      }
    }
  }
  Row {
    id: foot
    visible: root.view === "chat"
    width: parent.width
    spacing: 8
    // the model, the buttons and the key hint: a long model id first hides the hint, then is cut
    readonly property real btns: (effBtn.visible ? effBtn.width + 8 : 0) + autoBtn.width + 8 + (scrBtn.visible ? scrBtn.width + 8 : 0)
    Rectangle {   // the chosen model; click for the list
      id: chip
      width: Math.min(ct.implicitWidth + 16, foot.width - foot.btns); height: 22; radius: root.t.radiusSm ?? 7
      color: (cma.containsMouse && !root.api?.feedback) || root.profMenu ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.2) : Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.12)
      Text { id: ct; anchors.centerIn: parent; width: Math.min(implicitWidth, chip.width - 16); elide: Text.ElideMiddle; textFormat: Text.PlainText; text: "● " + (root.st?.model || "no model") + " · " + (root.st?.providerName ?? "") + (root.profMenu ? " ▾" : " ▴")
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
      MouseArea { id: cma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
        onClicked: { root.profMenu = !root.profMenu; if (root.profMenu) root.folderMenu = false; if (root.profMenu && (root.st?.chatModels.length ?? 0) > 5) pq.forceActiveFocus(); }
          Fb {} }
    }
    Rectangle {   // the active model's reasoning effort; click for the next one it supports
      id: effBtn
      visible: !!root.st?.model && (root.st?.activeSteps.length ?? 0) > 0
      width: visible ? et.implicitWidth + 16 : 0; height: 22; radius: root.t.radiusSm ?? 7
      color: (ema.containsMouse && !root.api?.feedback) ? root.ink(0.12) : root.ink(0.06)
      Text { id: et; anchors.centerIn: parent; text: (root.st?.effort || "effort off") + ((root.st?.activeSteps.length ?? 0) > 1 ? " ↻" : "")
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
      MouseArea { id: ema; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: root.st.nextEffort()
        Fb {} }
    }
    Rectangle {   // auto-approval by the judge model (Ctrl+A); lit = on
      id: autoBtn
      width: at.implicitWidth + 16; height: 22; radius: root.t.radiusSm ?? 7
      readonly property bool on: root.st?.autoApprove ?? false
      color: on ? root.t.accent : (ama.containsMouse && !root.api?.feedback) ? root.ink(0.12) : root.ink(0.06)
      Text { id: at; anchors.centerIn: parent; text: "Auto"
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: autoBtn.on ? (root.t.onAccent ?? "white") : root.t.fg }
      MouseArea { id: ama; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor   // allow-raw: chip toggle
        onClicked: root.st.setAutoApprove(!autoBtn.on)
          Fb {} }
    }
    Rectangle {   // how full the shell's /tmp is (only when something is in it); warn colour past 80 %
      id: scrBtn
      visible: (root.st?.scratchUsed ?? 0) > 0
      readonly property real used: (root.st?.scratchUsed ?? 0) / 1048576
      width: visible ? sct.implicitWidth + 16 : 0; height: 22; radius: root.t.radiusSm ?? 7
      color: root.ink(0.06)
      Text { id: sct; anchors.centerIn: parent
        text: "Scratch " + (scrBtn.used < 10 ? scrBtn.used.toFixed(1) : Math.round(scrBtn.used)) + " / " + (root.st?.scratchMb ?? 256) + " MB"
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: scrBtn.used > 0.8 * (root.st?.scratchMb ?? 256) ? root.warn : root.t.fg }
    }
    Small { width: Math.max(0, foot.width - chip.width - foot.btns - 8 - (kh.visible ? kh.implicitWidth + 8 : 0)); elide: Text.ElideRight; wrapMode: Text.NoWrap
      anchors.verticalCenter: parent.verticalCenter
      text: root.st?.flash ? root.st.flash : !(root.c?.ctxUsed ?? 0) ? "" : "Context " + Math.round(root.c.ctxUsed / 1000) + "K"
        + (root.c.ctxWindow ? " of " + Math.round(root.c.ctxWindow / 1000) + "K" : "") }
    Small { id: kh; visible: chip.width + foot.btns + implicitWidth + 16 <= foot.width; width: implicitWidth; wrapMode: Text.NoWrap; text: (root.c?.busy ?? false) ? (input.text ? "Enter to follow up · Esc close" : "Esc close") : "Enter send · Esc close" }
  }

  Connections {
    target: root.c ?? null
    function onReturned() { input.text = root.c.draft; input.cursorPosition = input.length; }
  }
  function sendInput() {
    if (c.send(input.text)) { input.text = ""; folderMenu = false; flick.latest(); }
  }
  function key(e) {
    const ctrl = e.modifiers & Qt.ControlModifier;
    if (c.approval && (e.key === Qt.Key_Return || e.key === Qt.Key_Enter) && !input.text) { c.approve(true); e.accepted = true; return; }
    if (e.key === Qt.Key_Escape && c.busy && c.tooSoon()) { e.accepted = true; return; }   // a second Esc must not close the panel
    if (e.key === Qt.Key_Escape && folderMenu) { folderMenu = false; e.accepted = true; return; }
    if (e.key === Qt.Key_Escape && profMenu) { profMenu = false; e.accepted = true; return; }
    if (e.key === Qt.Key_Escape && c.approval) { c.approve(false); e.accepted = true; return; }
    if ((e.key === Qt.Key_Return || e.key === Qt.Key_Enter) && !(e.modifiers & Qt.ShiftModifier)) { sendInput(); e.accepted = true; return; }
    if (!ctrl) return;
    switch (e.key) {
    case Qt.Key_N: st.newThread(); e.accepted = true; break;
    case Qt.Key_O: if (!stage) toggleView("history"); e.accepted = true; break;
    case Qt.Key_1: c.attach("screen"); e.accepted = true; break;
    case Qt.Key_2: c.attach("window"); e.accepted = true; break;
    case Qt.Key_Y: (e.modifiers & Qt.ShiftModifier) ? c.copyAll() : c.copyLast(); e.accepted = true; break;
    case Qt.Key_S: c.saveAll(); e.accepted = true; break;
    case Qt.Key_P: st.nextModel(); e.accepted = true; break;
    case Qt.Key_A: st.setAutoApprove(!st.autoApprove); e.accepted = true; break;
    }
  }

  // ---- artifacts ----
  Column {
    id: artifacts
    visible: root.view === "artifacts"
    width: parent.width
    spacing: 8
    // Height of the other visible children plus the spacing before `skip`.
    function restHeight(skip) {
      let h = 0;
      for (let i = 0; i < children.length; i++) {
        const c = children[i];
        if (c !== skip && c.visible && c.height > 0) h += c.height + spacing;
      }
      return h;
    }
    Rectangle {
      width: parent.width; height: 32; radius: root.t.radiusSm ?? 8; color: root.ink(0.04)
      TextInput {   // allow-raw: search field inside a plugin (irori's Field is not exported to plugins)
        id: aq
        x: 10; width: parent.width - 20; anchors.verticalCenter: parent.verticalCenter; clip: true
        font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg
        Text { visible: !aq.text; text: "Search"; font: aq.font; color: root.t.fgDim }
      }
    }
    Small { visible: !!root.st?.vaultError; color: root.warn; text: root.st?.vaultError ?? "" }
    ListView {
      id: vl
      width: parent.width
      height: root.stage ? 420
        : Math.min(contentHeight, Math.max(0, root.height - root.restHeight(artifacts) - artifacts.restHeight(vl)))
      clip: true; spacing: 6
      boundsBehavior: Flickable.StopAtBounds
      model: (root.st?.vault.artifacts ?? []).filter(a => !root.st.vaultGone.includes(a.name) && a.name.toLowerCase().includes(aq.text.toLowerCase())).map(a => a.name)
      delegate: ArtifactBox { required property var modelData; width: vl.width; name: modelData; full: true }
      Small { visible: vl.count === 0; text: aq.text ? "Nothing matches." : "Nothing here yet. Ask for a page or a report to keep." }
    }
    Row {
      spacing: 8
      Small { width: implicitWidth; anchors.verticalCenter: parent.verticalCenter; font.pixelSize: root.t.textXs
        readonly property int n: (root.st?.vault.artifacts ?? []).filter(a => !root.st.vaultGone.includes(a.name)).length
        text: n + (n === 1 ? " artifact · " : " artifacts · ") + root.size(root.st?.vault.used ?? 0) + " of 1 GB" }
      Btn { height: 24; label: "Show folder"; onClicked: root.st.showArtifact("") }
    }
  }

  // ---- history ----
  History {
    id: history
    withArtifacts: true
    onArtifacts: root.toggleView("artifacts")
    visible: root.view === "history"
    api: root.api
    width: parent.width
    height: root.stage ? 520 : Math.max(0, root.height - root.restHeight(history))
    onPicked: { root.view = "chat"; input.forceActiveFocus(); }
    onNewProject: root.view = "project"
  }
  ProjectInfo {
    id: projectInfo
    visible: root.view === "project"
    api: root.api
    width: parent.width
    height: root.stage ? Math.max(200, root.stageH - 40) : Math.max(0, root.height - root.restHeight(projectInfo))
    onDone: root.view = "chat"
  }
}
