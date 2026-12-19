import QtQuick
import Quickshell
import Quickshell.Io

// The AI panel's state, shared by the element and the panel. A send starts one irori-agent
// process for the turn (JSON Lines both ways): it streams text, reasoning and tool rows, asks
// for screenshots (`capture`, taken here so the panel can step out of the picture) and for
// approvals. Closing the panel does not stop a turn; Esc in the panel does (the process is killed).
// Power: nothing runs between turns. The key is read from the Secret Service per send.
QtObject {
  id: s
  required property var api

  // Settings (Settings page in the panel; settings.json under pluginSettings.ai)
  // Profiles: named sets of endpoint + models + effort (`profiles`, active one by name in `profile`).
  // Without `profiles` the old flat keys form one profile, "既定", so nothing changes until one is added.
  readonly property var profiles: (api.settings.profiles?.length ? api.settings.profiles : null) ?? [{
    name: "Default",
    baseUrl: api.settings.baseUrl ?? "https://llm.tail5426c0.ts.net/v1",
    model: api.settings.model ?? "vision",
    visionModel: api.settings.visionModel ?? "vision",
    effort: api.settings.effort ?? "low" }]
  readonly property var profile: profiles.find(p => p.name === api.settings.profile) ?? profiles[0]
  readonly property string profileName: profile.name
  readonly property string baseUrl: profile.baseUrl ?? ""
  readonly property string model: profile.model ?? ""
  readonly property string visionModel: profile.visionModel ?? ""
  readonly property string effort: profile.effort ?? "low"
  property string editName: ""       // settings page: the profile being edited (empty: the active one)
  readonly property var editing: profiles.find(p => p.name === editName) ?? profile

  function useProfile(name) { if (profiles.some(p => p.name === name)) api.set("profile", name); }
  function nextProfile() {
    const i = profiles.findIndex(p => p.name === profileName);
    useProfile(profiles[(i + 1) % profiles.length].name);
  }
  function writeProfiles(list) { api.set("profiles", list); }
  // one field of the profile being edited; a rename keeps it active / selected
  function setProfileField(key, value) {
    const old = editing.name;
    if (key === "name") {
      value = value.trim();
      if (!value || profiles.some(p => p.name === value)) return;
    }
    writeProfiles(profiles.map(p => p.name === old ? Object.assign({}, p, { [key]: value }) : p));
    if (key === "name") {
      if (old === profileName) api.set("profile", value);
      editName = value;
    }
  }
  function freeName(base) {
    let n = base, i = 2;
    while (profiles.some(p => p.name === n)) n = base + " " + i++;
    return n;
  }
  function addProfile() {
    const p = { name: freeName("New profile"), baseUrl: "", model: "", visionModel: "", effort: "low" };
    writeProfiles(profiles.concat([p])); editName = p.name;
  }
  function duplicateProfile() {
    const p = Object.assign({}, editing, { name: freeName(editing.name + " copy") });
    writeProfiles(profiles.concat([p])); editName = p.name;
  }
  function removeProfile() {
    if (profiles.length < 2) return;
    const gone = editing.name, rest = profiles.filter(p => p.name !== gone);
    writeProfiles(rest);
    if (gone === profileName) api.set("profile", rest[0].name);
    editName = "";
  }
  readonly property bool look: api.settings.look ?? true            // the AI may take screenshots
  readonly property int imageEdge: api.settings.imageEdge ?? 1280     // long edge of a screenshot, px
  readonly property string system: api.settings.system ?? ""
  readonly property int historyDays: api.settings.historyDays ?? 30   // 0: keep forever
  readonly property string textSize: api.settings.textSize ?? "textSm"  // chat text: an irori type-scale step
  // How reply text appears: "char" one character at a time (catches up in ~1.5 s; servers such as
  // OpenRouter send a reply in one piece), "line" whole lines, "raw" as it arrives.
  readonly property int toolBudget: api.settings.toolBudget ?? 1500   // tokens for irori's tool definitions
  readonly property string toolMode: api.settings.toolMode ?? "auto"  // each | code | auto (code mode past the budget)
  readonly property string textMode: api.settings.textMode ?? "char"

  readonly property string runDir: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/irori-ai"
  // the plugin's own build (Nix puts it in bin/), else irori-agent from PATH
  function agentCmd(args) {
    return ["sh", "-c", 'b="$1/bin/irori-agent"; [ -x "$b" ] || b=irori-agent; shift; exec "$b" "$@"', "sh", api.dir].concat(args);
  }

  // Conversation as the panel draws it: {kind: user|assistant|reasoning|tool|plan|error|note, text, name, args, ok, result, id, steps}
  property var items: []
  property string conversation: ""
  property bool busy: false
  property bool unread: false
  property int tokens: 0
  property var attachments: []       // [{path, label}] taken with Ctrl+1 / Ctrl+2, sent with the next question
  property var approval: null        // {id, name, args} while a tool waits for the user's OK
  property bool panelOpen: false     // set by the panel
  property var history: []           // [{id, title, updated_at}]
  property string status: ""         // settings page: connection check result

  // Status line while a turn runs (Panel draws it): what the agent is doing, round n of max
  property string activity: ""
  property int stepN: 0
  property int stepMax: 0
  property real startedAt: 0
  property int turnTokens: 0
  property int planAt: -1            // the plan card of this question
  property string turnVia: ""        // "model · profile" of the running turn, shown under its replies

  // Reply text received (revealFull) and how much of it items[revealAt] shows; see textMode
  property int revealAt: -1
  property string revealFull: ""
  readonly property bool revealing: revealAt >= 0 && revealAt < items.length && items[revealAt].text.length < revealFull.length
  property Timer typer: Timer {
    interval: 16; repeat: true
    running: s.panelOpen && s.textMode === "char" && s.revealing   // only while someone can see it
    onTriggered: s.typeTick()
  }
  function typeTick() {
    const cur = items[revealAt].text.length, left = revealFull.length - cur;
    if (left <= 0) return;
    let n = cur + Math.max(1, Math.ceil(left / 90));   // >= 60 chars/s; any backlog clears in ~1.5 s
    const c = revealFull.charCodeAt(n);
    if (c >= 0xDC00 && c <= 0xDFFF) n++;              // never split a surrogate pair
    patch(revealAt, { text: revealFull.slice(0, n) });
  }
  function flushReveal() {
    if (revealAt >= 0 && revealAt < items.length && items[revealAt].text !== revealFull) patch(revealAt, { text: revealFull });
  }
  onPanelOpenChanged: if (!panelOpen) flushReveal()
  function addText(d) {
    if (streamAt < 0) {
      flushReveal();
      streamAt = push({ kind: "assistant", text: "", via: turnVia });
      revealAt = streamAt; revealFull = "";
    }
    revealFull += d;
    if (!panelOpen || textMode === "raw") patch(streamAt, { text: revealFull });
    else if (textMode === "line") {
      const k = revealFull.lastIndexOf("\n");
      if (k >= 0 && k + 1 > items[streamAt].text.length) patch(streamAt, { text: revealFull.slice(0, k + 1) });
    }
  }
  // a reply is over (a tool, thinking, the next round or the end): line mode shows its last line
  function endOfReply() { if (textMode !== "char") flushReveal(); }

  function describe(name, a) {
    a = a || {};
    switch (name) {
    case "look_screen": return a.what === "screen" ? "Looking at the screen" : "Looking at the window";
    case "irori__windows": case "active_window": case "list_windows": return "Checking windows";
    case "irori__clipboard_read": case "read_clipboard": return "Reading the clipboard";
    case "irori__now_playing": case "now_playing": return "Checking what is playing";
    case "irori__status": return "Checking the desktop";
    case "web_search": return "Searching the web: " + (a.query ?? "");
    case "web_fetch": return "Reading " + String(a.url ?? "").replace(/^https?:\/\//, "").split("/")[0];
    case "search_memory": return "Searching memories";
    case "save_memory": case "update_memory": case "delete_memory": return "Saving a memory";
    default: return "Running " + name.replace("__", ".");
    }
  }

  property int streamAt: -1          // index of the assistant item being streamed into
  property int thinkAt: -1           // index of the reasoning item being streamed into
  property var pending: null         // the request waiting for the key lookup
  property string errText: ""

  function push(item) { items = items.concat([item]); return items.length - 1; }
  function patch(i, f) {
    if (i < 0 || i >= items.length) return;
    const c = items.slice();
    c[i] = Object.assign({}, c[i], f);
    items = c;
  }

  function newConversation() {
    if (busy) return;
    conversation = ""; items = []; tokens = 0; attachments = []; unread = false;
    revealAt = -1; revealFull = ""; planAt = -1;
  }

  function send(text) {
    text = (text || "").trim();
    if (busy || (!text && attachments.length === 0)) return false;
    push({ kind: "user", text: text, images: attachments.length });
    pending = { conversation: conversation, text: text,
      attachments: attachments.map(a => ({ path: a.path, mime: "image/jpeg" })) };
    attachments = [];
    flushReveal();
    busy = true; streamAt = -1; thinkAt = -1; errText = ""; planAt = -1;
    turnVia = model + " · " + profileName;
    activity = "Thinking"; stepN = 0; stepMax = 0; startedAt = Date.now(); turnTokens = 0;
    keyLookup.command = ["secret-tool", "lookup", "service", "irori-ai", "url", keyUrl(baseUrl)];
    keyLookup.running = true;
    return true;
  }

  function config(key, brave) {
    return { base_url: baseUrl, model: model, vision_model: visionModel, api_key: key || null,
      system: system, reasoning_effort: effort, look: look, brave_key: brave || null, tool_budget: toolBudget, tool_mode: toolMode };
  }

  // 1. key for this base URL (Secret Service; ~/.config/irori/ai-key as a fallback on machines without one)
  property Process keyLookup: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: keyLookup.out = text.trim() }
    onExited: {
      if (keyLookup.out) { s.startTurn(keyLookup.out); return; }
      keyFile.reload();
      s.startTurn(keyFile.text().trim());
    }
  }
  property FileView keyFile: FileView {
    path: Quickshell.env("HOME") + "/.config/irori/ai-key"
    blockLoading: true
    printErrors: false
  }

  // 2. the turn
  // The keyring entry is per base URL; a trailing slash or spaces must not make a different entry.
  function keyUrl(u) { return String(u ?? "").trim().replace(/\/+$/, ""); }
  property bool turnHasKey: false
  function startTurn(key) {
    if (!pending) { busy = false; return; }
    turnHasKey = !!key;
    const req = Object.assign({}, pending, { config: config(key, "") });
    pending = null;
    agent.request = JSON.stringify(req);
    agent.command = agentCmd(["turn"]);
    agent.running = true;
  }

  property Process agent: Process {
    property string request: ""
    stdinEnabled: true
    onStarted: write(request + "\n")
    stdout: SplitParser { onRead: line => s.onEvent(line) }
    stderr: StdioCollector { onStreamFinished: if (text.trim()) s.errText = text.trim().split("\n").pop() }
    onExited: (code, status) => {
      if (s.busy && code !== 0 && s.errText) s.push({ kind: "error", text: s.errText + s.authHint(s.errText) });
      s.busy = false; s.approval = null; s.activity = "";
      if (!s.panelOpen) s.unread = true;
    }
  }

  function answer(obj) { if (agent.running) agent.write(JSON.stringify(obj) + "\n"); }

  function onEvent(line) {
    let e = null;
    try { e = JSON.parse(line); } catch (x) { return; }
    switch (e.ev) {
    case "start": conversation = e.conversation; break;
    case "step": stepN = e.n; stepMax = e.max; endOfReply(); activity = "Thinking"; break;
    case "reasoning":   // thinking, and plain text outside reply
      if (streamAt >= 0) endOfReply();
      streamAt = -1;
      activity = "Thinking";
      if (thinkAt < 0) thinkAt = push({ kind: "reasoning", text: "" });
      patch(thinkAt, { text: items[thinkAt].text + e.d });
      break;
    case "text":        // the reply tool's text, streamed
      thinkAt = -1;
      activity = "Writing";
      addText(e.d);
      break;
    case "tool":
      endOfReply();
      streamAt = -1; thinkAt = -1;
      activity = describe(e.name, e.args);
      if (e.name !== "done") push({ kind: "tool", id: e.id, name: e.name, args: JSON.stringify(e.args) });
      break;
    case "result": {
      activity = "Thinking";
      const i = items.findIndex(it => it.kind === "tool" && it.id === e.id);
      patch(i, { ok: e.ok, result: e.result });
      break;
    }
    case "plan":        // one card per question, rewritten by each plan call
      endOfReply();
      streamAt = -1; thinkAt = -1;
      if (planAt < 0) planAt = push({ kind: "plan", steps: e.steps ?? [] });
      else patch(planAt, { steps: e.steps ?? [] });
      break;
    case "usage": tokens += e.total; turnTokens += e.total; break;
    case "capture":
      activity = e.what === "screen" ? "Looking at the screen" : "Looking at the window";
      capture(e.what, path => answer({ id: e.id, path: path, window: lastWindow }),
              err => answer({ id: e.id, error: err })); break;
    case "tools":       // irori's AI tool definitions (api.tools); the agent picks which ones the model sees
      answer({ id: e.id, tools: api.tools ? api.tools.list({}) : [] }); break;
    case "call_tool":   // the agent asked the user in the panel already when irori would have asked (confirmed)
      activity = "Running " + e.name.replace("__", ".");
      api.tools.call(e.name, e.args ?? {}, { confirmed: e.confirmed === true, caller: "AI" },
                     r => answer(Object.assign({ id: e.id }, r)));
      break;
    case "approve":
      activity = "Waiting for approval";
      approval = { id: e.id, name: e.name, args: JSON.stringify(e.args) };
      if (!panelOpen) api.openPanel("Chat");
      break;
    case "error": push({ kind: "error", text: e.message + authHint(e.message) }); errText = ""; break;
    case "end": {
      endOfReply();
      if (e.reason === "max_steps") push({ kind: "note", text: "Stopped at the step limit" });
      const secs = Math.round((Date.now() - startedAt) / 1000);
      const tk = turnTokens >= 1000 ? (turnTokens / 1000).toFixed(1) + "k" : String(turnTokens);
      push({ kind: "note", text: secs + " s · " + e.steps + " steps" + (turnTokens ? " · " + tk + " tokens (all steps)" : "") });
      break;
    }
    }
  }


  function approve(ok) {
    if (!approval) return;
    answer({ id: approval.id, ok: ok });
    approval = null;
  }

  function stop() {
    if (!busy) return;
    keyLookup.running = false;
    pending = null;
    agent.running = false;
    flushReveal();
    push({ kind: "note", text: "Stopped" });
    busy = false; approval = null; activity = "";
  }

  // ---- screenshots ----
  // what: "window" (focused window) or "screen" (focused monitor). The panel steps aside while it is open.
  property var lastWindow: null
  property var shotDone: null
  property var shotFail: null
  property string shotWhat: ""
  property bool reopen: false
  function capture(what, done, fail) {
    if (shot.running || shotInfo.running) { fail("busy"); return; }
    shotWhat = what; shotDone = done; shotFail = fail;
    reopen = panelOpen;
    if (panelOpen) api.closePanel();
    shotInfo.command = ["sh", "-c", "hyprctl -j activewindow; printf '\\n@@\\n'; hyprctl -j monitors"];
    shotDelay.restart();
  }
  property Timer shotDelay: Timer { interval: 300; onTriggered: shotInfo.running = true }   // let the panel fade out
  property Process shotInfo: Process {
    stdout: StdioCollector { onStreamFinished: s.shoot(text) }
  }
  function shoot(text) {
    let win = null, mons = [];
    const parts = text.split("\n@@\n");   // activewindow object, then the monitors array
    try { win = JSON.parse(parts[0]); } catch (x) {}
    try { mons = JSON.parse(parts[1]); } catch (x) {}
    const mon = mons.find(m => m.focused) || mons[0];
    if (!mon) { finishShot(null, "no monitor"); return; }
    const out = runDir + "/shot-" + Date.now() + ".jpg";
    let args;
    if (shotWhat === "window" && win?.at && win?.size) {
      lastWindow = { class: win.class, title: win.title };
      const sc = Math.min(1, imageEdge / Math.max(win.size[0], win.size[1]));
      args = ["-g", win.at[0] + "," + win.at[1] + " " + win.size[0] + "x" + win.size[1], "-s", String(sc)];
    } else {
      lastWindow = null;
      const w = mon.width / (mon.scale || 1), h = mon.height / (mon.scale || 1);
      args = ["-o", mon.name, "-s", String(Math.min(1, imageEdge / Math.max(w, h)))];
    }
    shot.out = out;
    shot.command = ["sh", "-c", 'mkdir -p "$1" && chmod 700 "$1" && shift && exec grim -t jpeg -q 80 "$@"', "sh", runDir].concat(args).concat([out]);
    shot.running = true;
  }
  property Process shot: Process {
    property string out: ""
    stderr: StdioCollector { id: shotErr }
    onExited: code => s.finishShot(code === 0 ? shot.out : null, shotErr.text.trim() || "grim failed")
  }
  function finishShot(path, err) {
    if (reopen) api.openPanel("Chat");
    reopen = false;
    const d = shotDone, f = shotFail;
    shotDone = null; shotFail = null;
    if (path) d(path); else f(err);
  }
  // Ctrl+1 / Ctrl+2 in the panel: attach to the next question
  function attach(what) {
    capture(what, path => { attachments = attachments.concat([{ path: path, label: what === "window" ? (lastWindow?.title ?? "window") : "screen" }]); },
            err => push({ kind: "error", text: "Screenshot failed: " + err }));
  }
  function detach(i) { const a = attachments.slice(); a.splice(i, 1); attachments = a; }

  // ---- history ----
  function loadHistory() {
    if (historyDays > 0) histProc.command = agentCmd(["prune", String(historyDays)]);
    else histProc.command = agentCmd(["list"]);
    histProc.then = historyDays > 0 ? "list" : "";
    histProc.running = true;
  }
  function open(id) {
    if (busy) return;
    showProc.command = agentCmd(["show", id]);
    showProc.running = true;
  }
  function remove(id) {
    histProc.command = agentCmd(["delete", id]);
    histProc.then = "list";
    histProc.running = true;
    if (id === conversation) newConversation();
  }
  property Process histProc: Process {
    property string then: ""
    stdout: StdioCollector {
      onStreamFinished: {
        let j = null;
        try { j = JSON.parse(text); } catch (x) {}
        if (j?.conversations) s.history = j.conversations;
        if (histProc.then === "list") { histProc.then = ""; histProc.command = s.agentCmd(["list"]); histProc.running = true; }
      }
    }
  }
  property Process showProc: Process {
    stdout: StdioCollector {
      onStreamFinished: {
        let j = null;
        try { j = JSON.parse(text); } catch (x) {}
        if (!j?.items) return;
        s.flushReveal(); s.revealAt = -1; s.revealFull = ""; s.planAt = -1;
        s.conversation = j.conversation;
        s.items = j.items.filter(it => !(it.kind === "tool" && it.name === "done"));
        s.tokens = 0;
      }
    }
  }

  // ---- settings page ----
  function authHint(msg) {
    if (!/\b401\b|unauthori[sz]ed/i.test(msg)) return "";
    return turnHasKey ? "\nThe server refused the API key saved for " + keyUrl(baseUrl) + "."
                      : "\nNo API key is saved for " + keyUrl(baseUrl) + ". Save one in Settings (with this profile selected).";
  }
  // Check = GET /models with the key saved for the edited profile's URL (servers such as OpenRouter
  // answer 401 without one), and say whether a key was found.
  function check() {
    status = "Checking…";
    checkKey.out = "";
    checkKey.command = ["secret-tool", "lookup", "service", "irori-ai", "url", keyUrl(editing.baseUrl)];
    checkKey.running = true;
  }
  property Process checkKey: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: checkKey.out = text.trim() }
    onExited: {
      let k = checkKey.out;
      if (!k) { keyFile.reload(); k = keyFile.text().trim(); }
      checkProc.hasKey = !!k;
      checkProc.request = JSON.stringify({ base_url: s.editing.baseUrl, api_key: k || null });
      checkProc.command = s.agentCmd(["models", "--config", "-"]);
      checkProc.running = true;
    }
  }
  property Process checkProc: Process {
    property string request: ""
    property bool hasKey: false
    stdinEnabled: true
    onStarted: { write(request); request = ""; stdinEnabled = false; }
    onRunningChanged: if (!running) stdinEnabled = true
    stderr: StdioCollector { id: checkErr }
    stdout: StdioCollector { id: checkOut }
    onExited: {
      let j = null;
      try { j = JSON.parse(checkOut.text); } catch (x) {}
      const key = hasKey ? "key saved" : "no key saved";
      const err = checkErr.text.trim().replace(/^irori-agent: /, "").split("\n")[0].slice(0, 120);
      s.status = j?.models ? "Connected · " + j.models.length + " models · " + key
                           : "Cannot connect · " + key + (err ? " · " + err : "");
    }
  }

  // The key goes over stdin, never on a command line.
  function saveKey(key) {
    const url = keyUrl(editing.baseUrl);
    if (!url) { status = "Set the base URL first, then save the key"; return; }
    keySave.key = key.trim(); keySave.url = url;
    keySave.command = ["secret-tool", "store", "--label=irori AI", "service", "irori-ai", "url", url];
    keySave.running = true;
  }
  property Process keySave: Process {
    property string key: ""
    property string url: ""
    stdinEnabled: true
    onStarted: { write(key); key = ""; stdinEnabled = false; }
    onExited: code => s.status = code === 0 ? "Key saved for " + keySave.url : "Could not save the key (no Secret Service? Use ~/.config/irori/ai-key)"
  }

  function copyLast() {
    flushReveal();
    const a = items.slice().reverse().find(it => it.kind === "assistant");
    if (a) Quickshell.execDetached(["wl-copy", "--", a.text]);
  }
}
