pragma ComponentBehavior: Bound
import QtQuick

// The AI panel: chat, history and settings in one column (design: docs in the irori AI design doc).
// Keys (input focused): Enter send, Shift+Enter newline, Esc stop / close, Ctrl+N new, Ctrl+O history,
// Ctrl+1 / Ctrl+2 attach the screen / the focused window, Ctrl+Y copy the last answer,
// Ctrl+P next profile (the chip at the bottom opens the list).
// While a tool waits for approval: Enter runs it, Esc declines.
// It exists only while open; the conversation lives in State.
Column {
  id: root
  required property var api
  readonly property var st: api.state
  readonly property var t: api.theme
  function ink(a) { return t.ink ? t.ink(a) : Qt.rgba(0, 0, 0, a); }
  readonly property color card: t.card ?? "white"
  readonly property color warn: t.danger ?? "#B03A2E"
  property string view: "chat"     // chat | history | settings
  property bool profMenu: false    // the profile list above the bottom row
  // Chat text size: one of irori's type-scale steps (Settings > 表示 > 文字サイズ); notes and tool
  // details go one step smaller.
  readonly property var smaller: ({ textSm: "textXs", textMd: "textSm", textLg: "textMd", textXl: "textLg" })
  readonly property string sizeKey: smaller[st?.textSize] ? st.textSize : "textSm"
  readonly property int body: t[sizeKey] ?? t.textSm
  readonly property int small: t[smaller[sizeKey]] ?? t.textXs
  width: 440
  spacing: 10

  Component.onCompleted: { if (st) { st.panelOpen = true; st.unread = false; } input.forceActiveFocus(); }
  Component.onDestruction: if (st) st.panelOpen = false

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
    width: 26; height: 26; radius: 8
    color: on ? root.t.accent : ma.containsMouse ? root.ink(0.09) : root.ink(0.05)
    Icon { anchors.centerIn: parent; code: ib.code; color: ib.on ? root.t.onAccent : root.t.fg }
    MouseArea { id: ma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: ib.clicked() }
  }
  component Btn: Rectangle {
    id: b
    property string label
    property bool primary: false
    signal clicked()
    width: bl.implicitWidth + 24; height: 30; radius: 9
    color: primary ? root.t.accent : bm.containsMouse ? root.ink(0.09) : root.ink(0.06)
    Text { id: bl; anchors.centerIn: parent; text: b.label; font.family: root.t.font; font.pixelSize: root.t.textSm
      color: b.primary ? root.t.onAccent : root.t.fg }
    MouseArea { id: bm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: b.clicked() }
  }
  component Small: Text {
    width: parent?.width ?? 0
    wrapMode: Text.Wrap
    font.family: root.t.font
    font.pixelSize: root.t.textSm
    color: root.t.fgDim
  }

  // ---- header ----
  Row {
    width: parent.width
    spacing: 6
    Text {
      width: parent.width - 3 * 32
      anchors.verticalCenter: parent.verticalCenter
      elide: Text.ElideRight
      font.family: root.t.font; font.pixelSize: root.t.textMd; font.weight: Font.DemiBold
      color: root.t.fg
      text: root.view === "history" ? "履歴" : root.view === "settings" ? "AI · 設定"
        : (root.st?.items.find(it => it.kind === "user")?.text.split("\n")[0] || "新しい会話")
    }
    IconBtn { code: 0xF0415; tip: "新しい会話 (Ctrl+N)"; onClicked: { root.st.newConversation(); root.view = "chat"; } }  // plus
    IconBtn { code: 0xF02DA; on: root.view === "history"; tip: "履歴 (Ctrl+O)"; onClicked: root.toggleView("history") }   // history
    IconBtn { code: 0xF0493; on: root.view === "settings"; tip: "設定"; onClicked: root.toggleView("settings") }          // cog
  }
  function toggleView(v) {
    view = view === v ? "chat" : v;
    if (view === "history") st.loadHistory();
    if (view === "chat") input.forceActiveFocus();
  }

  // ---- chat ----
  Flickable {
    id: flick
    visible: root.view === "chat"
    width: parent.width
    height: 460
    clip: true
    contentHeight: msgs.implicitHeight
    boundsBehavior: Flickable.StopAtBounds
    onContentHeightChanged: if (contentHeight > height) contentY = contentHeight - height   // follow the stream

    Column {
      id: msgs
      width: flick.width
      spacing: 10

      Column {
        visible: (root.st?.items.length ?? 0) === 0
        width: parent.width
        topPadding: 120
        spacing: 8
        Text { anchors.horizontalCenter: parent.horizontalCenter; text: "何を聞きますか？"
          font.family: root.t.font; font.pixelSize: root.t.textLg; font.weight: Font.DemiBold; color: root.t.fg }
        Small { horizontalAlignment: Text.AlignHCenter
          text: (root.st?.look ?? true) ? "画面のことなら、必要なときに AI が自分で見ます。" : "AI は画面を見ません（設定でオン）。" }
      }

      Repeater {
        model: root.st?.items ?? []
        delegate: Item {
          id: row
          required property var modelData
          readonly property var it: modelData
          width: msgs.width
          height: content.height
          Loader {
            id: content
            width: parent.width
            sourceComponent: row.it.kind === "user" ? userC : row.it.kind === "assistant" ? asstC
              : row.it.kind === "reasoning" ? thinkC : row.it.kind === "tool" ? toolC : row.it.kind === "plan" ? planC : noteC
            property var it: row.it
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
      height: ub.height
      Rectangle {
        id: ub
        anchors.right: parent.right
        width: Math.min(parent.width - 60, ut.implicitWidth + 24)
        height: ut.implicitHeight + 16
        radius: 12
        color: root.card
        border.color: root.ink(0.06)
        Text { id: ut; x: 12; y: 8; width: parent.width - 24; wrapMode: Text.Wrap
          text: uc.it.text + (uc.it.images ? "\n[スクショ ×" + uc.it.images + "]" : "")
          font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg }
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
      Text {
        width: ac.width
        rightPadding: 16
        wrapMode: Text.Wrap
        textFormat: Text.MarkdownText
        // a single newline is a line break here, not a space (models write "five lines" with plain newlines)
        text: (ac.it.text ?? "").replace(/([^\n])\n(?!\n)/g, "$1  \n")
        font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg
        onLinkActivated: link => Qt.openUrlExternally(link)
      }
      Text {   // which model and profile answered (only for replies made since profiles exist)
        visible: !!ac.it.via
        text: ac.it.via ?? ""
        font.family: root.t.mono; font.pixelSize: root.t.textXs; color: root.t.fgDim
      }
    }
  }
  Component {
    id: thinkC
    Column {
      readonly property var it: parent?.it ?? ({})
      property bool open: false
      width: parent?.width ?? 0
      spacing: 4
      id: th
      Text {
        text: (th.open ? "▾ " : "▸ ") + "考えた過程" + (th.it.text ? "" : "…")
        font.family: root.t.font; font.pixelSize: root.small; color: root.t.fgDim
        MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: th.open = !th.open }
      }
      Small { visible: th.open; text: th.it.text; font.pixelSize: root.small }
    }
  }
  Component {
    id: toolC
    Column {
      id: tc
      readonly property var it: parent?.it ?? ({})
      property bool open: false
      readonly property var names: ({ look_screen: "画面を見た", irori__windows: "窓の一覧を読んだ", irori__clipboard_read: "クリップボードを読んだ",
        irori__now_playing: "再生中の曲を見た", irori__status: "デスクトップの状態を見た", irori__volume_set: "音量を変えた",
        active_window: "アクティブな窓を見た", list_windows: "窓の一覧を読んだ",
        read_clipboard: "クリップボードを読んだ", now_playing: "再生中の曲を見た", web_search: "Web で調べた", web_fetch: "Web ページを読んだ",
        save_memory: "記憶した", update_memory: "記憶を直した", delete_memory: "記憶を消した", search_memory: "記憶を探した" })
      width: parent?.width ?? 0
      Row {
        spacing: 8
        height: Math.max(24, root.body * 2)
        Text {
          anchors.verticalCenter: parent.verticalCenter
          text: tc.it.ok === undefined ? "…" : tc.it.ok ? "✓" : "✕"
          color: tc.it.ok === false ? root.warn : root.t.accent
          font.pixelSize: root.body
        }
        Text {
          anchors.verticalCenter: parent.verticalCenter
          width: tc.width - 30 - nm.implicitWidth
          elide: Text.ElideRight
          text: tc.names[tc.it.name] ?? tc.it.name
          font.family: root.t.font; font.pixelSize: root.body; color: root.t.fgDim
        }
        Text { id: nm; anchors.verticalCenter: parent.verticalCenter; text: tc.it.name
          font.family: root.t.mono; font.pixelSize: root.small; color: root.t.fgDim }
        MouseArea { width: tc.width; height: parent.height; x: -parent.x; cursorShape: Qt.PointingHandCursor; onClicked: tc.open = !tc.open }   // allow-raw: row toggle
      }
      Small { visible: tc.open; font.family: root.t.mono; font.pixelSize: root.small
        text: (tc.it.args ?? "") + (tc.it.result ? "\n→ " + tc.it.result : "") }
    }
  }
  Component {
    id: planC
    Rectangle {
      id: pc
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      height: pcol.implicitHeight + 16
      radius: 10
      color: root.ink(0.035)
      border.color: root.ink(0.06)
      Column {
        id: pcol
        x: 12; y: 8; width: parent.width - 24
        spacing: 2
        Text { text: "計画"; font.family: root.t.font; font.pixelSize: root.small; font.weight: Font.DemiBold; color: root.t.fgDim }
        Repeater {
          model: pc.it.steps ?? []
          delegate: Row {
            id: ps
            required property var modelData
            readonly property string stage: modelData.status ?? "todo"
            spacing: 8
            Text { width: root.body; text: ps.stage === "done" ? "✓" : ps.stage === "doing" ? "◐" : "○"
              font.family: root.t.mono; font.pixelSize: root.body; color: ps.stage === "doing" ? root.t.accent : root.t.fgDim }
            Text { width: pcol.width - root.body - 8; wrapMode: Text.Wrap; text: ps.modelData.text ?? ""
              font.family: root.t.font; font.pixelSize: root.body; font.strikeout: ps.stage === "done"
              font.weight: ps.stage === "doing" ? Font.Medium : Font.Normal
              color: ps.stage === "doing" ? root.t.accent : ps.stage === "done" ? root.t.fgDim : root.t.fg }
          }
        }
      }
    }
  }
  Component {
    id: noteC
    Text {
      readonly property var it: parent?.it ?? ({})
      width: parent?.width ?? 0
      wrapMode: Text.Wrap
      text: it.text
      font.family: root.t.font; font.pixelSize: root.small
      color: it.kind === "error" ? root.warn : root.t.fgDim
    }
  }

  // approval card
  Rectangle {
    visible: root.view === "chat" && !!root.st?.approval
    width: parent.width
    height: ac.implicitHeight + 24
    radius: 12
    color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.08)
    border.color: root.t.accent
    Column {
      id: ac
      x: 12; y: 12; width: parent.width - 24
      spacing: 8
      Text { text: "実行してよいですか"; font.family: root.t.font; font.pixelSize: root.t.textXs; font.weight: Font.DemiBold; color: root.t.accent }
      Small { color: root.t.fg; font.family: root.t.mono; text: (root.st?.approval?.name ?? "") + " " + (root.st?.approval?.args ?? "") }
      Row {
        spacing: 8
        Btn { label: "実行（Enter）"; primary: true; onClicked: root.st.approve(true) }
        Btn { label: "やめる（Esc）"; onClicked: root.st.approve(false) }
      }
    }
  }

  // attachments + input
  Row {
    visible: root.view === "chat" && (root.st?.attachments.length ?? 0) > 0
    spacing: 6
    Repeater {
      model: root.st?.attachments ?? []
      delegate: Rectangle {
        required property var modelData
        required property int index
        height: 24; radius: 6
        width: al.implicitWidth + 30
        color: root.ink(0.06)
        Text { id: al; x: 8; anchors.verticalCenter: parent.verticalCenter; text: "▭ " + parent.modelData.label
          font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg; elide: Text.ElideRight; width: Math.min(implicitWidth, 160) }
        Text { anchors.right: parent.right; anchors.rightMargin: 8; anchors.verticalCenter: parent.verticalCenter; text: "×"
          font.pixelSize: root.t.textSm; color: root.t.fgDim
          MouseArea { anchors.fill: parent; anchors.margins: -4; onClicked: root.st.detach(parent.parent.index) } }
      }
    }
  }
  // status line: only while a turn runs; the Panel exists only while open, so these timers stop when it closes
  Rectangle {
    id: statusLine
    visible: root.view === "chat" && (root.st?.busy ?? false)
    width: parent.width
    height: Math.max(28, root.small * 2.4)
    radius: 8
    color: Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.08)
    property int frame: 0
    property int secs: 0
    readonly property var frames: ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
    Timer { running: statusLine.visible; repeat: true; interval: 90; onTriggered: statusLine.frame = (statusLine.frame + 1) % 10 }
    Timer { running: statusLine.visible; repeat: true; interval: 1000; triggeredOnStart: true
      onTriggered: statusLine.secs = Math.max(0, Math.round((Date.now() - (root.st?.startedAt ?? Date.now())) / 1000)) }
    Row {
      x: 10; width: parent.width - 20
      anchors.verticalCenter: parent.verticalCenter
      spacing: 8
      Text { id: spin; text: statusLine.frames[statusLine.frame]; font.family: root.t.mono; font.pixelSize: root.body; color: root.t.accent }
      Text { width: parent.width - spin.implicitWidth - meta.implicitWidth - 16; elide: Text.ElideRight
        anchors.verticalCenter: parent.verticalCenter
        text: root.st?.activity || "考えています"; font.family: root.t.font; font.pixelSize: root.small; color: root.t.fg }
      Text { id: meta; anchors.verticalCenter: parent.verticalCenter
        readonly property int tk: root.st?.turnTokens ?? 0
        text: statusLine.secs + " 秒" + ((root.st?.stepN ?? 0) ? " · " + root.st.stepN + "/" + Math.max(root.st.stepN, root.st.stepMax) : "")
              + (tk ? " · 計 " + (tk >= 1000 ? (tk / 1000).toFixed(1) + "k" : tk) : "")
        font.family: root.t.mono; font.pixelSize: root.small; color: root.t.fgDim }
    }
  }
  Row {
    visible: root.view === "chat"
    width: parent.width
    spacing: 6
    IconBtn { code: 0xF0379; tip: "画面を付ける (Ctrl+1)"; anchors.verticalCenter: parent.verticalCenter; onClicked: root.st.attach("screen") }   // monitor
    IconBtn { code: 0xF05B6; tip: "窓を付ける (Ctrl+2)"; anchors.verticalCenter: parent.verticalCenter; onClicked: root.st.attach("window") }     // window-maximize
    Rectangle {
      width: parent.width - 3 * 32
      height: Math.max(34, input.contentHeight + 16)
      radius: 10
      color: root.card
      border.color: input.activeFocus ? root.t.accent : root.ink(0.12)
      TextEdit {   // allow-raw: multi-line chat input (irori's Field is one line)
        id: input
        x: 12; y: 8; width: parent.width - 24
        wrapMode: TextEdit.Wrap
        font.family: root.t.font; font.pixelSize: root.body; color: root.t.fg
        selectByMouse: true
        Text { visible: !input.text && !input.preeditText; text: (root.st?.items.length ?? 0) ? "続けて質問…" : "質問を入力"
          font: input.font; color: root.t.fgDim }
        Keys.onPressed: e => root.key(e)
      }
    }
    IconBtn {
      anchors.verticalCenter: parent.verticalCenter
      code: (root.st?.busy ?? false) ? 0xF04DB : 0xF005D   // stop / arrow-up
      on: true
      onClicked: root.st.busy ? root.st.stop() : root.sendInput()
    }
  }
  Rectangle {   // profile list (the chip below toggles it)
    visible: root.view === "chat" && root.profMenu
    width: 260; height: pl.implicitHeight + 8; radius: 10
    color: root.card; border.color: root.ink(0.1)
    Column {
      id: pl
      x: 4; y: 4; width: parent.width - 8
      Small { leftPadding: 8; topPadding: 4; bottomPadding: 4; text: "プロファイル（Ctrl+P で次へ）"; font.pixelSize: root.t.textXs }
      Repeater {
        model: root.st?.profiles ?? []
        Rectangle {
          id: po
          required property var modelData
          readonly property bool cur: modelData.name === root.st.profileName
          width: pl.width; height: 28; radius: 7
          color: cur ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.14) : pma.containsMouse ? root.ink(0.05) : "transparent"
          Text { x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; elide: Text.ElideRight
            text: (po.cur ? "✓ " : "") + po.modelData.name + "  ·  " + (po.modelData.model ?? "")
            font.family: root.t.font; font.pixelSize: root.t.textSm; font.weight: po.cur ? Font.DemiBold : Font.Normal; color: root.t.fg }
          MouseArea { id: pma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
            onClicked: { root.st.useProfile(po.modelData.name); root.profMenu = false; input.forceActiveFocus(); } }
        }
      }
      Rectangle {
        width: pl.width; height: 28; radius: 7
        color: sma.containsMouse ? root.ink(0.05) : "transparent"
        Small { x: 8; width: parent.width - 16; anchors.verticalCenter: parent.verticalCenter; text: "設定を開く…" }
        MouseArea { id: sma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
          onClicked: { root.profMenu = false; root.view = "settings"; } }
      }
    }
  }
  Row {
    visible: root.view === "chat"
    width: parent.width
    spacing: 8
    Rectangle {   // the active profile; click for the list
      id: chip
      width: ct.implicitWidth + 16; height: 22; radius: 7
      color: cma.containsMouse || root.profMenu ? Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.2) : Qt.rgba(root.t.accent.r, root.t.accent.g, root.t.accent.b, 0.12)
      Text { id: ct; anchors.centerIn: parent; text: "● " + (root.st?.profileName ?? "") + (root.profMenu ? " ▾" : " ▴")
        font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fg }
      MouseArea { id: cma; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
        onClicked: root.profMenu = !root.profMenu }
    }
    Small { width: parent.width - kh.implicitWidth - chip.width - 16; elide: Text.ElideRight; wrapMode: Text.NoWrap
      anchors.verticalCenter: parent.verticalCenter
      text: ((root.st?.tokens ?? 0) ? "計 " + root.st.tokens.toLocaleString() + " トークン · " : "") + (root.st?.model ?? "") }
    Small { id: kh; width: implicitWidth; text: (root.st?.busy ?? false) ? "Esc で止める" : "Enter 送信 · Esc 閉じる" }
  }

  function sendInput() {
    if (st.send(input.text)) input.text = "";
  }
  function key(e) {
    const ctrl = e.modifiers & Qt.ControlModifier;
    if (st.approval && (e.key === Qt.Key_Return || e.key === Qt.Key_Enter) && !input.text) { st.approve(true); e.accepted = true; return; }
    if (e.key === Qt.Key_Escape && profMenu) { profMenu = false; e.accepted = true; return; }
    if (e.key === Qt.Key_Escape) {
      e.accepted = true;
      if (st.approval) st.approve(false);
      else if (st.busy) st.stop();
      else api.closePanel();
      return;
    }
    if ((e.key === Qt.Key_Return || e.key === Qt.Key_Enter) && !(e.modifiers & Qt.ShiftModifier)) { sendInput(); e.accepted = true; return; }
    if (!ctrl) return;
    switch (e.key) {
    case Qt.Key_N: st.newConversation(); e.accepted = true; break;
    case Qt.Key_O: toggleView("history"); e.accepted = true; break;
    case Qt.Key_1: st.attach("screen"); e.accepted = true; break;
    case Qt.Key_2: st.attach("window"); e.accepted = true; break;
    case Qt.Key_Y: st.copyLast(); e.accepted = true; break;
    case Qt.Key_P: st.nextProfile(); e.accepted = true; break;
    }
  }

  // ---- history ----
  Flickable {
    visible: root.view === "history"
    width: parent.width
    height: 520
    clip: true
    contentHeight: hl.implicitHeight
    Column {
      id: hl
      width: parent.width
      spacing: 2
      Small { visible: (root.st?.history.length ?? 0) === 0; text: "まだ会話がありません。" + ((root.st?.historyDays ?? 0) > 0 ? root.st.historyDays + " 日より古いものは消えます。" : "") }
      Repeater {
        model: root.st?.history ?? []
        delegate: Rectangle {
          id: hr
          required property var modelData
          width: hl.width; height: 40; radius: 8
          color: hm.containsMouse ? root.ink(0.06) : "transparent"
          MouseArea { id: hm; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
            onClicked: { root.st.open(hr.modelData.id); root.view = "chat"; input.forceActiveFocus(); } }
          Text { x: 10; anchors.verticalCenter: parent.verticalCenter; width: parent.width - 120; elide: Text.ElideRight
            text: hr.modelData.title || "（無題）"; font.family: root.t.font; font.pixelSize: root.t.textSm; color: root.t.fg }
          Text { anchors.right: del.left; anchors.rightMargin: 8; anchors.verticalCenter: parent.verticalCenter
            text: Qt.formatDateTime(new Date(hr.modelData.updated_at), "M/d H:mm"); font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
          IconBtn { id: del; anchors.right: parent.right; anchors.rightMargin: 6; anchors.verticalCenter: parent.verticalCenter
            code: 0xF01B4; onClicked: root.st.remove(hr.modelData.id) }   // delete
        }
      }
    }
  }

  // ---- settings ----
  Loader {
    active: root.view === "settings"
    visible: active
    width: parent.width
    source: "Settings.qml"
    onLoaded: { item.api = root.api; }
  }
}
