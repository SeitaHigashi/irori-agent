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

  Section { text: "プロファイル" }
  Small2 { text: "接続先とモデルの組。パネル下のチップか Ctrl+P で切り替える" }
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
    Btn { text: "＋ 追加"; onClicked: root.st.addProfile() }
    Btn { text: "複製"; onClicked: root.st.duplicateProfile() }
    Btn { text: "削除"; enabled: (root.st?.profiles.length ?? 0) > 1; onClicked: root.st.removeProfile() }
    Item { width: root.width - 3 * 70 - 90 - 4 * 6; height: 1 }
    Btn { width: 90; text: root.st?.editing.name === root.st?.profileName ? "使用中" : "これを使う"; primary: true
      enabled: root.st?.editing.name !== root.st?.profileName; onClicked: root.st.useProfile(root.st.editing.name) }
  }
  FieldRow { title: "名前"; mono: false; value: root.st?.editing.name ?? ""; onSaved: v => root.st.setProfileField("name", v) }
  FieldRow { title: "ベース URL"; note: "OpenAI 互換"; value: root.st?.editing.baseUrl ?? ""; onSaved: v => root.st.setProfileField("baseUrl", v.trim()) }
  FieldRow { title: "API キー"; note: "任意。キーリングに保存（この URL 用）"; secret: true; onSaved: v => root.st.saveKey(v) }
  Row {
    width: root.width; height: 40; spacing: 10
    Label { title: "状態"; anchors.verticalCenter: parent.verticalCenter }
    Text { anchors.verticalCenter: parent.verticalCenter; width: root.width - 260; elide: Text.ElideRight
      text: root.st?.status || "押したときだけ /models を確かめる"; font.family: root.t.font; font.pixelSize: root.t.textXs; color: root.t.fgDim }
    Btn { anchors.verticalCenter: parent.verticalCenter; text: "確かめる"; onClicked: root.st.check() }
  }
  FieldRow { title: "ふだんのモデル"; note: "文字だけの会話"; value: root.st?.editing.model ?? ""; onSaved: v => root.st.setProfileField("model", v.trim()) }
  FieldRow { title: "画像があるときのモデル"; note: "空なら同じモデル。切替は最初の返答が遅れる"; value: root.st?.editing.visionModel ?? ""; onSaved: v => root.st.setProfileField("visionModel", v.trim()) }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "考える深さ"; note: "reasoning_effort"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.editing.effort ?? "low"
      options: [{ l: "送らない", v: "" }, { l: "low", v: "low" }, { l: "medium", v: "medium" }, { l: "high", v: "high" }]
      onPicked: v => root.st.setProfileField("effort", v) }
  }

  Section { text: "画面" }
  Row {
    width: root.width; height: 48; spacing: 10
    Label { title: "AI が画面を見る"; note: "必要と判断したら自分で撮る（1 ターン 3 回まで）"; width: root.width - 60; anchors.verticalCenter: parent.verticalCenter }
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
    Label { title: "画像の長辺"; note: "小さいほど速く、文脈を食わない"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.imageEdge ?? 1280
      options: [{ l: "768", v: 768 }, { l: "1280", v: 1280 }, { l: "1920", v: 1920 }]
      onPicked: v => root.api.set("imageEdge", v) }
  }

  Section { text: "ツール" }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "ツールの呼び方"; note: "自動は下の量を超えたらコードで呼ぶ"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.toolMode ?? "auto"
      options: [{ l: "個別", v: "each" }, { l: "コード", v: "code" }, { l: "自動", v: "auto" }]
      onPicked: v => root.api.set("toolMode", v) }
  }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "irori のツールに使う量"; note: "超えると質問に合うものだけ渡し、残りは tool_search で探す（トークン）"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.toolBudget ?? 1500
      options: [{ l: "500", v: 500 }, { l: "1500", v: 1500 }, { l: "4000", v: 4000 }, { l: "全部", v: 1000000 }]
      onPicked: v => root.api.set("toolBudget", v) }
  }

  Section { text: "表示" }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "文字サイズ"; note: "チャットの文字。irori の文字サイズの段から選ぶ"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.textSize ?? "textSm"
      options: [{ l: "標準 " + root.t.textSm, v: "textSm" }, { l: "中 " + root.t.textMd, v: "textMd" },
                { l: "大 " + root.t.textLg, v: "textLg" }, { l: "特大 " + root.t.textXl, v: "textXl" }]
      onPicked: v => root.api.set("textSize", v) }
  }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "文字の出し方"; note: "返事の文字。まとめて届くサーバーでも書いているように見せる"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.textMode ?? "char"
      options: [{ l: "1 文字ずつ", v: "char" }, { l: "1 行ずつ", v: "line" }, { l: "届いたまま", v: "raw" }]
      onPicked: v => root.api.set("textMode", v) }
  }

  Section { text: "会話" }
  FieldRow { title: "追加の指示"; note: "システムプロンプトに足す"; mono: false; value: root.st?.system ?? ""; onSaved: v => root.api.set("system", v) }
  Row {
    width: root.width; height: 44; spacing: 10
    Label { title: "履歴を残す期間"; note: "履歴を開いたときに古いものを消す"; anchors.verticalCenter: parent.verticalCenter }
    Seg { anchors.verticalCenter: parent.verticalCenter; value: root.st?.historyDays ?? 30
      options: [{ l: "7 日", v: 7 }, { l: "30 日", v: 30 }, { l: "ずっと", v: 0 }]
      onPicked: v => root.api.set("historyDays", v) }
  }
}
