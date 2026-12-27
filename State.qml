import QtQuick
import Quickshell
import Quickshell.Io
import "Tags.js" as Tags

// The AI panel's state, shared by the element and the panel. A send starts one irori-agent
// process for the turn (JSON Lines both ways): it streams text, reasoning and tool rows, asks
// for screenshots (`capture`, taken here so the panel can step out of the picture) and for
// approvals. Closing the panel does not stop a turn; Esc in the panel does (the process is killed).
// Power: nothing runs between turns. The key is read from the Secret Service per send.
QtObject {
  id: s
  required property var api

  // Settings (Settings page in the panel; settings.json under pluginSettings.ai)
  // Providers (endpoint + key + vision model) each hold the models switched on for chat
  // (`providers`: [{name, baseUrl, visionModel, tags, models: [{id, effort}]}]; an id carries its tags,
  // "model:tag", and `tags` are the ones typed in Settings, offered on every model); the chat picks one of
  // them, flat, by `current` {provider, id}. Older settings (`profiles`, or the flat baseUrl/model
  // keys) read as one provider per profile with its model switched on.
  readonly property var legacyProfiles: (api.settings.profiles?.length ? api.settings.profiles : null) ?? [{
    name: "Default",
    baseUrl: api.settings.baseUrl ?? "https://llm.tail5426c0.ts.net/v1",
    model: api.settings.model ?? "vision",
    visionModel: api.settings.visionModel ?? "vision",
    effort: api.settings.effort ?? "low" }]
  readonly property var providers: (api.settings.providers?.length ? api.settings.providers : null)
    ?? legacyProfiles.map(p => ({ name: p.name, baseUrl: p.baseUrl ?? "", visionModel: p.visionModel ?? "",
                                  models: p.model ? [{ id: p.model, effort: p.effort ?? "low" }] : [] }))
  // every switched-on model, flat: {provider, id, effort, baseUrl, visionModel}
  readonly property var chatModels: providers.reduce((all, p) => all.concat((p.models ?? []).map(m =>
    ({ provider: p.name, id: m.id,
       effort: reasoningOf(m.id, p.name)?.efforts?.length === 0 ? "" : m.effort ?? "low",   // no reasoning: send none
       baseUrl: p.baseUrl ?? "", visionModel: p.visionModel ?? "" }))), [])
  readonly property var currentRef: api.settings.current ?? (api.settings.profile ? { provider: api.settings.profile } : null)
  readonly property var active: chatModels.find(m => m.provider === currentRef?.provider && (!currentRef?.id || m.id === currentRef.id))
    ?? chatModels[0] ?? { provider: providers[0]?.name ?? "", id: "", effort: "", baseUrl: providers[0]?.baseUrl ?? "", visionModel: "" }
  readonly property string providerName: active.provider
  readonly property string baseUrl: active.baseUrl
  readonly property string model: active.id
  readonly property string visionModel: active.visionModel
  readonly property string effort: active.effort

  // the chat's effort button: next of the active model's steps
  readonly property var activeSteps: effortSteps(model, providerName)
  function nextEffort() {
    if (activeSteps.length > 1) setModelEffort(model, activeSteps[(activeSteps.indexOf(effort) + 1) % activeSteps.length], providerName);
  }
  function useModel(provider, id) { api.set("current", { provider: provider, id: id }); }
  function nextModel() {
    if (!chatModels.length) return;
    const i = chatModels.findIndex(m => m.provider === active.provider && m.id === active.id);
    const n = chatModels[(i + 1) % chatModels.length];
    useModel(n.provider, n.id);
  }

  // ---- settings: providers and their models ----
  property string settingsTab: "models"   // the Settings tab last open
  property string editName: ""       // the provider being edited (empty: the active one)
  readonly property var editing: providers.find(p => p.name === editName) ?? providers.find(p => p.name === providerName) ?? providers[0]
  function writeProviders(list) { api.set("providers", list); }
  function patchProvider(name, f) { writeProviders(providers.map(p => p.name === name ? Object.assign({}, p, f(p)) : p)); }
  function setProviderField(key, value) {
    const old = editing.name;
    if (key === "name") {
      value = value.trim();
      if (!value || providers.some(p => p.name === value)) return;
      // keep the chat on the same model and the fetched list under the new name
      if (currentRef?.provider === old) api.set("current", { provider: value, id: currentRef.id ?? "" });
      if (catalogs[old]) { const c = Object.assign({}, catalogs); c[value] = c[old]; delete c[old]; catalogs = c; saveCatalogs(); }
      editName = value;
    }
    patchProvider(old, p => ({ [key]: value }));
  }
  function freeName(base) {
    let n = base, i = 2;
    while (providers.some(p => p.name === n)) n = base + " " + i++;
    return n;
  }
  function addProvider() {
    const p = { name: freeName("New provider"), baseUrl: "", visionModel: "", models: [] };
    writeProviders(providers.concat([p])); editName = p.name; status = "";
  }
  function removeProvider() {
    if (providers.length < 2) return;
    const gone = editing.name;
    writeProviders(providers.filter(p => p.name !== gone));
    editName = ""; status = "";
  }
  function isOn(id) { return (editing.models ?? []).some(m => m.id === id); }
  function setModelOn(id, on) {
    id = id.trim();
    if (!id) return;
    patchProvider(editing.name, p => ({ models: on
      ? (p.models ?? []).filter(m => m.id !== id).concat([{ id: id, effort: firstEffort(id) }])
      : (p.models ?? []).filter(m => m.id !== id) }));
  }
  // What the provider's /models said about a model's reasoning (OpenRouter only; see `models` in the CLI):
  // {efforts: [low..high] | null, default, mandatory}, or undefined when the server doesn't say.
  function reasoningOf(id, prov) { return Tags.lookup(catalogs["@reasoning"]?.[prov ?? editing.name], id); }
  // The efforts the settings row steps through; "" = off (send none). [] = the model doesn't reason.
  function effortSteps(id, prov) {
    const r = reasoningOf(id, prov);
    if (!r) return ["", "low", "medium", "high"];
    if (r.efforts?.length === 0) return [];
    return (r.mandatory ? [] : [""]).concat(r.efforts ?? ["low", "medium", "high"]);
  }
  function firstEffort(id) {
    const r = reasoningOf(id), steps = effortSteps(id);
    if (!r) return "low";
    return steps.includes(r.default) ? r.default : steps.includes("low") ? "low" : steps[0] ?? "";
  }
  function setModelEffort(id, effort, prov) {
    patchProvider(prov ?? editing.name, p => ({ models: (p.models ?? []).map(m => m.id === id ? { id: m.id, effort: effort } : m) }));
  }
  // Tags ("model:tag") of the edited provider's models: see Tags.js
  function tagParts(id) { return Tags.parts(id, catalogs[editing.name] ?? []); }
  // the tags offered for a model: the provider's typed ones, plus those its id already carries
  function tagChoices(id) {
    const saved = editing.tags ?? [];
    return saved.concat(tagParts(id).yours.filter(t => t && !saved.includes(t)));
  }
  // the switched-on model `id` becomes `next` (other tags), in place; the chat stays on it. `tags` (optional): the
  // provider's new typed tags, in the same save: of three saves in a row, irori loses the second.
  function retag(id, next, tags) {
    if (id === next && !tags) return;
    const inChat = active.provider === editing.name && active.id === id;
    const steps = effortSteps(next);
    patchProvider(editing.name, p => ({ tags: tags ?? p.tags ?? [], models: (p.models ?? []).map(m => m.id !== id || id === next ? m
      : { id: next, effort: steps.includes(m.effort) ? m.effort : firstEffort(next) }) }));
    if (inChat && id !== next) useModel(editing.name, next);
  }
  // Model lists fetched with "Fetch list" (GET /models), per provider name; a cache, not a setting.
  property var catalogs: ({})
  property FileView catalogFile: FileView {
    path: Quickshell.env("HOME") + "/.cache/irori/ai-models.json"
    onLoaded: { try { s.catalogs = JSON.parse(text()) ?? {}; } catch (x) {} }
  }
  function saveCatalogs() {
    Quickshell.execDetached(["sh", "-c", 'mkdir -p "$(dirname "$1")" && printf %s "$2" > "$1"', "sh", catalogFile.path, JSON.stringify(catalogs)]);
  }
  // the edited provider's models for the settings list: fetched ones plus switched-on ones not in it
  function modelRows(query, onOnly) {
    const on = (editing.models ?? []).map(m => m.id);
    const dec = decisionIds(editing);   // decision models judge only, never chat
    let ids = on.concat((catalogs[editing.name] ?? []).filter(id => !on.includes(id) && !dec.includes(id)));
    if (onOnly) ids = on;
    const words = query.toLowerCase().split(/\s+/).filter(w => w);
    return ids.filter(id => words.every(w => id.toLowerCase().includes(w)));
  }

  readonly property bool look: api.settings.look ?? true            // the AI may take screenshots
  readonly property int imageEdge: api.settings.imageEdge ?? 1280     // long edge of a screenshot, px
  readonly property string system: api.settings.system ?? ""
  readonly property int historyDays: api.settings.historyDays ?? 30   // 0: keep forever
  readonly property string textSize: api.settings.textSize ?? "textSm"  // chat text: an irori type-scale step
  // How reply text appears: "char" one character at a time (catches up in ~1.5 s; servers such as
  // OpenRouter send a reply in one piece), "line" whole lines, "raw" as it arrives.
  readonly property int toolBudget: api.settings.toolBudget ?? 1500   // tokens for irori's tool definitions
  readonly property int reportEvery: api.settings.reportEvery ?? 10   // rounds without a reply before a progress report
  readonly property string toolMode: api.settings.toolMode ?? "auto"  // each | code | auto (code mode past the budget)
  readonly property string textMode: api.settings.textMode ?? "char"
  readonly property bool shell: api.settings.shell ?? true            // offer run_shell
  // Web search services, by the id gotoku knows; the key is saved under `url`. A new service is one more row.
  readonly property var searchServices: [{ id: "brave", name: "Brave", url: "https://api.search.brave.com" }]
  readonly property string searchId: api.settings.searchService ?? "brave"   // "off", or an id above
  readonly property var search: searchServices.find(x => x.id === searchId) ?? null
  readonly property bool files: api.settings.files ?? shell           // offer read_file / write_file / edit_file
  // commands run_shell runs without asking (writes always ask); same list as shell::PRESET in the agent.
  // One word = the program with any arguments, more words = only commands starting with them.
  readonly property var shellPreset: ["ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "pwd", "echo", "date", "whoami", "id", "uname", "uptime", "df",
    "du", "free", "ps", "which", "file", "stat", "sort", "uniq", "cut", "tr", "nproc", "lsblk", "journalctl",
    "systemctl status", "systemctl show", "systemctl cat", "systemctl is-active", "systemctl is-enabled", "systemctl is-failed",
    "systemctl list-units", "systemctl list-unit-files", "systemctl list-timers",
    "loginctl list-sessions", "loginctl show-session", "loginctl session-status",
    "git status", "git log", "git diff", "git show", "git blame",
    "nix path-info", "nix why-depends",
    "hyprctl monitors", "hyprctl clients", "hyprctl workspaces", "hyprctl activewindow", "hyprctl devices", "hyprctl version",
    "nmcli general status", "nmcli device status",
    "bluetoothctl show", "bluetoothctl devices",
    "wpctl status",
    "ip addr show", "ip route show"]
  readonly property var shellAllow: api.settings.shellAllow ?? shellPreset
  // sites web_fetch opens without a card after the chat read from this PC: "docs.rs" or "github.com/me"
  readonly property var webAllow: api.settings.webAllow ?? []

  // Auto-approval (design doc: auto-approval by a judge model): a judge model decides before a confirm card.
  readonly property bool autoApprove: api.settings.autoApprove ?? false
  readonly property var judgeRef: api.settings.judgeModel ?? null          // {provider, id}; null = same as chat
  // judge candidates: only decision models (typed answers on <base>/systemone, no chat); chat LLMs are never
  // offered (Seita 2026-12-20). Found by Fetch list (`/models` output_modalities "decisions": OpenRouter,
  // llama-swap v262+) or marked by hand per provider (`decision`: ids) for servers that don't say.
  function decisionIds(p) {
    const found = catalogs["@decision"]?.[p.name] ?? [];
    return found.concat((p.decision ?? []).filter(id => !found.includes(id)));
  }
  readonly property var judgeModels: providers.reduce((all, p) =>
    all.concat(decisionIds(p).map(id => ({ provider: p.name, id: id, baseUrl: p.baseUrl ?? "" }))), [])
  readonly property var judgeModel: (judgeRef && judgeModels.find(m => m.provider === judgeRef.provider && m.id === judgeRef.id)) ?? judgeModels[0] ?? null
  readonly property int judgeThreshold: api.settings.judgeThreshold ?? 70        // % of P(safe), 50..99
  property string judgeStatus: ""
  function judgeConfig(key) {
    return { enabled: autoApprove && !!judgeModel, base_url: judgeModel?.baseUrl ?? "", model: judgeModel?.id ?? "", api_key: key || null,
             threshold: judgeThreshold / 100 };
  }

  // the shell isolation's /tmp: one folder per conversation in memory, size limit in MB (Settings > Safety)
  readonly property string scratchRoot: (Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/irori/scratch"
  readonly property int scratchMb: Math.max(16, Math.min(4096, Number(api.settings.scratchMb) || 256))
  property real scratchUsed: 0
  function scratchDir(conv) { return scratchRoot + "/" + String(conv).replace(/[^A-Za-z0-9_-]/g, "_"); }
  function clearScratch(conv) { Quickshell.execDetached(["rm", "-rf", conv ? scratchDir(conv) : scratchRoot]); scratchUsed = 0; }
  function refreshScratch() { scratchDu.running = true; }
  property Process scratchDu: Process {   // the folders' size, only when asked (Settings open, Clear)
    command: ["sh", "-c", 'du -sb "$1" 2>/dev/null | cut -f1', "sh", s.scratchRoot]
    stdout: StdioCollector { onStreamFinished: s.scratchUsed = parseInt(text) || 0 }
  }
  Component.onCompleted: {   // leftovers of an earlier run (a killed turn leaves its isolation folders too)
    clearScratch("");
    Quickshell.execDetached(["rm", "-rf", scratchRoot.replace(/scratch$/, "shell")]);
  }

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
  // Tools waiting for the user's OK, oldest first: {id, name, args, ...}. The panel shows the first one.
  property var approvals: []
  readonly property var approval: approvals[0] ?? null
  property int approvalsDone: 0      // answered since the queue was last empty ("2 of 3")
  property real approvalAt: 0        // when the shown card came up, or the last one was answered
  // a press right after a card changed was meant for what was there before
  function tooSoon() { return Date.now() - approvalAt < 500; }
  property bool idle: false          // the AI itself waits for a card or a running call
  property int views: 0              // open chat views: the panel, the bottom island (Stage.qml)
  property int stages: 0             // bottom islands among them
  readonly property bool panelOpen: views > 0
  property string draft: ""          // the unsent question
  // Sent while the turn runs, not with the model yet: [{id, text, attachments}]
  property var follows: []
  property int followSeq: 0
  property bool agentUp: false       // the turn's process took its request and reads more lines
  signal returned()                  // follow-ups that never got there went back into `draft`
  // The chat's current folder and the instruction files read there (the agent's `folder` event / command)
  property string folder: "~"
  property var folderFiles: []       // [{path, bytes, cut}]
  property var folderSkipped: []
  property var folderRecent: []
  property string folderError: ""
  property var history: []           // [{id, title, updated_at}]
  property string status: ""         // settings page: connection check result

  // Status line while a turn runs (Panel draws it): what the agent is doing, round n of max
  property string activity: ""
  readonly property string statusText: {
    if (!busy) return "";
    const n = approvals.length;
    const r = items.filter(it => it.kind === "tool" && it.ok === undefined && it.phase === "running" && it.name !== "run_code").length;
    if (idle) return n ? "Waiting for your answer" : "Waiting for " + (r > 1 ? r + " running tools" : "a running tool");
    if (n) return activity + " · " + n + " waiting for you";
    return activity + (r && (activity === "Thinking" || activity === "Writing") ? " · " + r + " running" : "");
  }
  property int stepN: 0
  property int reportStep: 0
  property real startedAt: 0
  property int turnTokens: 0
  property int planAt: -1            // the plan card of this question
  property string turnVia: ""        // "model · provider" of the running turn, shown under its replies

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
    name = name.replace(/^agent__/, "");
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
    case "change_folder": return "Changing folder";
    default: return fileLabel({ name: name, args: JSON.stringify(a) }) || "Running " + name.replace("__", ".");
    }
  }
  // "Edited notes.md · +3 −1" for a file tool's row, "" for any other tool
  function fileLabel(it) {
    if (it.name === "change_folder") {
      let r = {};
      try { r = JSON.parse(it.result) ?? {}; } catch (x) {}
      const n = (r.files ?? []).length;
      return r.path ? "Folder: " + r.path + (n ? " · read " + n + (n > 1 ? " instruction files" : " instruction file") : "") : "Change folder";
    }
    const kind = /(?:^|__)(read|write|edit)_file$/.exec(it.name)?.[1];
    if (!kind) return "";
    let a = {}, r = {};
    try { a = JSON.parse(it.args) ?? {}; } catch (x) {}
    try { r = JSON.parse(it.result) ?? {}; } catch (x) {}   // a long one is cut and doesn't parse
    const f = String(a.path ?? "").split("/").pop() || "a file";
    if (kind === "read") return "Read " + f + (r.to ? " · lines " + r.from + "–" + r.to : "");
    const did = it.ok === true && r.applied !== false && r.changed !== false;
    return (did ? (r.created ? "Created " : kind === "write" ? "Wrote " : "Edited ") : (kind === "write" ? "Write " : "Edit ")) + f
      + (r.added !== undefined ? " · +" + r.added + (r.removed ? " −" + r.removed : "") : "");
  }

  property int streamAt: -1          // index of the assistant item being streamed into
  property int thinkAt: -1           // index of the reasoning item being streamed into
  property var pending: null         // the request waiting for the key lookup
  property string errText: ""

  property int uids: 0
  function tagged(item) { item.uid = ++uids; return item; }   // names the row for the panel, so it is updated, not rebuilt
  function push(item) { tagged(item); items = items.concat([item]); return items.length - 1; }
  function rowOf(id) {   // the newest one: call ids can come again in a later turn
    for (let i = items.length - 1; i >= 0; i--) if (items[i].kind === "tool" && items[i].id === id) return i;
    return -1;
  }
  // A call from a program goes under its run_code row, also when the chat went on since
  function pushSub(item) {
    let at = rowOf(item.of) + 1;
    if (at <= 0) at = items.length;
    while (at < items.length && items[at].of === item.of) at++;
    items = items.slice(0, at).concat([tagged(item)], items.slice(at));
    if (streamAt >= at) streamAt++;
    if (thinkAt >= at) thinkAt++;
    if (planAt >= at) planAt++;
    if (revealAt >= at) revealAt++;
  }
  // the turn is over: nothing is open any more
  function closeTurn() {
    if (items.some(it => it.kind === "tool" && it.ok === undefined))
      items = items.map(it => it.kind === "tool" && it.ok === undefined ? Object.assign({}, it, { ok: false, result: '{"error":"stopped"}', judging: false }) : it);
    approvals = []; approvalsDone = 0; idle = false; activity = "";
  }
  function patch(i, f) {
    if (i < 0 || i >= items.length) return;
    const c = items.slice();
    c[i] = Object.assign({}, c[i], f);
    items = c;
  }

  function newConversation() {
    if (busy) return;
    if (conversation) clearScratch(conversation);
    conversation = ""; items = []; tokens = 0; attachments = []; unread = false;
    revealAt = -1; revealFull = ""; planAt = -1;
    loadFolder("~");
  }

  // ---- current folder ----
  function takeFolder(j) { folder = j.path; folderFiles = j.files ?? []; folderSkipped = j.skipped ?? []; folderError = ""; }
  // Sets the chat's folder (used from the next question) and lists what it would read there
  function loadFolder(path) {
    path = String(path ?? "").trim();
    if (busy || !path || folderProc.running) return;
    folderProc.command = agentCmd(["folder", path]);
    folderProc.running = true;
  }
  property Process folderProc: Process {
    stdout: StdioCollector {
      onStreamFinished: {
        let j = null;
        try { j = JSON.parse(text); } catch (x) {}
        if (!j?.path) return;
        s.takeFolder(j);
        s.folderRecent = j.recent ?? [];
      }
    }
    stderr: StdioCollector { id: folderErr }
    onExited: code => { if (code !== 0) s.folderError = folderErr.text.trim().split("\n").pop().replace(/^irori-agent: /, ""); }
  }

  function send(text) {
    text = (text || "").trim();
    if (!text && attachments.length === 0) return false;
    if (busy) { followUp(text); return true; }
    push({ kind: "user", text: text, images: attachments.length });
    pending = { conversation: conversation, text: text, folder: folder,
      attachments: attachments.map(a => ({ path: a.path, mime: "image/jpeg" })) };
    attachments = [];
    flushReveal();
    busy = true; streamAt = -1; thinkAt = -1; errText = ""; planAt = -1;
    turnVia = model + " · " + providerName;
    activity = "Thinking"; stepN = 0; reportStep = 0; startedAt = Date.now(); turnTokens = 0;
    keyLookup.command = ["secret-tool", "lookup", "service", "irori-ai", "url", keyUrl(baseUrl)];
    keyLookup.running = true;
    return true;
  }

  // A follow-up: the agent hands it to the model before its next round.
  function followUp(text) {
    const f = { id: "f" + (++followSeq), text: text, attachments: attachments };
    attachments = [];
    follows = follows.concat([f]);
    if (agentUp) writeFollow(f);
  }
  function writeFollow(f) { answer({ follow: f.id, text: f.text, attachments: f.attachments.map(a => ({ path: a.path, mime: "image/jpeg" })) }); }
  // the agent says whether it still could (it may be with the model already)
  function unfollow(id) {
    if (agentUp) answer({ unfollow: id });
    else takeBack(id);
  }
  function takeBack(id) {
    giveBack(follows.filter(f => f.id === id));
    follows = follows.filter(f => f.id !== id);
  }
  function giveBack(list) {
    if (!list.length) return;
    draft = [draft].concat(list.map(f => f.text)).filter(t => t).join("\n");
    attachments = list.reduce((a, f) => a.concat(f.attachments), attachments);
    returned();
  }
  // the turn ended before they got to it: they are the next question
  function sendLeft(list) {
    const mine = attachments;
    attachments = list.reduce((a, f) => a.concat(f.attachments), []);
    send(list.map(f => f.text).filter(t => t).join("\n\n"));
    attachments = mine;
  }

  function config(key, searchKey) {
    return { base_url: baseUrl, model: model, vision_model: visionModel, api_key: key || null,
      system: system, reasoning_effort: effort, look: look, search: search && searchKey ? { service: search.id, key: searchKey } : null, tool_budget: toolBudget, tool_mode: toolMode, report_every: reportEvery,
      shell: shell, files: files, scratch_mb: scratchMb, shell_allow: shellAllow, web_allow: webAllow, judge: judgeConfig(judgeKey) };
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
    blockAllReads: true   // blockLoading would return the old key right after reload()
    printErrors: false
  }

  // 2. the turn
  // The keyring entry is per base URL; a trailing slash or spaces must not make a different entry.
  function keyUrl(u) { return String(u ?? "").trim().replace(/\/+$/, ""); }
  property bool turnHasKey: false
  property string judgeKey: ""
  property string turnKey: ""
  // the judge on another endpoint needs that endpoint's key (looked up only when auto-approval is on)
  function startTurn(key) {
    if (!pending) { busy = false; return; }
    turnKey = key;
    if (autoApprove && judgeModel && keyUrl(judgeModel.baseUrl) !== keyUrl(baseUrl)) {
      judgeKeyLookup.command = ["secret-tool", "lookup", "service", "irori-ai", "url", keyUrl(judgeModel.baseUrl)];
      judgeKeyLookup.running = true;
      return;
    }
    launch(key, key);
  }
  property Process judgeKeyLookup: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: judgeKeyLookup.out = text.trim() }
    onExited: s.launch(s.turnKey, judgeKeyLookup.out)
  }
  function launch(key, jkey) {
    if (!pending) { busy = false; return; }
    turnHasKey = !!key;
    judgeKey = jkey || "";
    if (search) findSearchKey(go); else go("");
  }
  function go(searchKey) {
    if (!pending) { busy = false; return; }
    const req = Object.assign({}, pending, { config: config(turnKey, searchKey) });
    pending = null; judgeKey = ""; turnKey = "";
    agent.request = JSON.stringify(req);
    agent.command = agentCmd(["turn"]);
    agent.running = true;
  }

  property Process agent: Process {
    property string request: ""
    stdinEnabled: true
    onStarted: {
      write(request + "\n");
      s.follows.forEach(s.writeFollow);
      s.agentUp = true;
    }
    stdout: SplitParser { onRead: line => s.onEvent(line) }
    stderr: StdioCollector { onStreamFinished: if (text.trim()) s.errText = text.trim().split("\n").pop() }
    onExited: (code, status) => {
      if (s.busy && code !== 0 && s.errText) s.push({ kind: "error", text: s.errText + s.authHint(s.errText) });
      s.agentUp = false;
      s.busy = false; s.closeTurn();
      if (!s.panelOpen) s.unread = true;
      const left = s.follows;
      s.follows = [];
      if (!left.length) return;
      if (code === 0) s.sendLeft(left);
      else s.giveBack(left);
    }
  }

  function answer(obj) { if (agent.running) agent.write(JSON.stringify(obj) + "\n"); }

  function onEvent(line) {
    let e = null;
    try { e = JSON.parse(line); } catch (x) { return; }
    if (["step", "reasoning", "text"].includes(e.ev) || (e.ev === "tool" && !e.in)) idle = false;
    switch (e.ev) {
    case "start": conversation = e.conversation; break;
    case "folder":      // at the start of a turn, and after change_folder
      takeFolder(e);
      if (e.note) push({ kind: "note", text: e.note });
      if (e.handover) push({ kind: "handover", folder: e.path, text: e.handover });
      break;
    case "scratch": scratchUsed = e.used; break;   // after run_shell / the turn: how full the shell's /tmp is
    case "follow":      // the model has it now: an ordinary message, where it arrived
      follows = follows.filter(f => f.id !== e.id);
      endOfReply();
      streamAt = -1; thinkAt = -1;
      push({ kind: "user", text: e.text, images: e.images ?? 0, follow: true });
      break;
    case "unfollow": if (e.ok) takeBack(e.id); break;
    case "step": stepN = e.n; endOfReply(); activity = "Thinking"; break;
    case "report": reportStep = e.n; break;   // the next reply is a progress report: it gets a heading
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
      if (reportStep) {
        flushReveal(); streamAt = -1;
        push({ kind: "report", step: reportStep });
        reportStep = 0;
        if (!panelOpen) unread = true;
        addText(e.d.replace(/^\n+/, ""));
      } else addText(e.d);
      break;
    case "tool": {
      const row = { kind: "tool", id: e.id, name: e.name, args: JSON.stringify(e.args), sub: e.in === "run_code", of: e.of,
                    phase: e.phase ?? "running", since: Date.now() };
      if (row.sub) { pushSub(row); break; }
      endOfReply();
      streamAt = -1; thinkAt = -1;
      activity = describe(e.name, e.args);
      push(row);
      break;
    }
    case "phase":       // queued | asking | running
      patch(rowOf(e.call), { phase: e.phase, since: Date.now(), judging: false }); break;
    case "idle": idle = e.on !== false; break;
    case "withdraw":    // nobody waits for this answer any more
      dropApproval(e.id); break;
    case "result": {
      if (activity !== "Writing") activity = "Thinking";
      patch(rowOf(e.id), { ok: e.ok, result: e.result, images: e.images ?? 0, why: e.why ?? null, judging: false });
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
    case "judging": {   // the judge model is looking at this call
      activity = "Checking with the judge";
      patch(rowOf(e.call), { judging: true });
      break;
    }
    case "auto": {      // the judge allowed it: it runs without a card
      patch(rowOf(e.call), { judging: false, judge: e.judge });
      break;
    }
    case "approve":
      if (activity !== "Writing") activity = "Thinking";
      patch(rowOf(e.call), { judging: false });
      if (!approvals.length) approvalAt = Date.now();
      approvals = approvals.concat([{ id: e.id, name: e.name, args: JSON.stringify(e.args), shell: e.shell ?? null, file: e.file ?? null, web: e.web ?? null, judge: e.judge ?? null,
                   command: e.shell ? (e.args?.command ?? "") + (e.args?.cwd || folder !== "~" ? "   (in " + (e.args?.cwd || folder) + ")" : "") : "" }]);
      if (!panelOpen) api.openPanel("Chat", "panel");   // it opens by itself: never over the work in the bottom island
      break;
    case "error": push({ kind: "error", text: e.message + authHint(e.message) }); errText = ""; break;
    case "end": {
      endOfReply();
      if (e.reason === "stalled") push({ kind: "note", text: "Stopped: no progress" });
      const secs = Math.round((Date.now() - startedAt) / 1000);
      const tk = turnTokens >= 1000 ? (turnTokens / 1000).toFixed(1) + "k" : String(turnTokens);
      push({ kind: "note", text: secs + " s · " + e.steps + " steps" + (turnTokens ? " · " + tk + " tokens (all steps)" : "") });
      break;
    }
    }
  }


  // run_shell's "Always allow": the card's programs join the list, for this turn too
  function approveAlways() {
    const add = approval?.shell?.remember ?? [];
    if (!add.length || tooSoon()) return;
    api.set("shellAllow", shellAllow.concat(add.filter(p => !shellAllow.includes(p))));
    // the other open cards it covers go with it
    for (const a of approvals.filter(x => x.shell?.remember?.length && x.shell.remember.every(p => add.includes(p)))) {
      answer({ id: a.id, ok: true, allow_commands: add });
      approvalsDone++;
      dropApproval(a.id);
    }
  }
  // web_fetch's "Always allow": the site joins the list, for this turn too, and its other open cards go with it
  function approveSite() {
    const site = approval?.web?.site;
    if (!site || tooSoon()) return;
    if (!webAllow.includes(site)) api.set("webAllow", webAllow.concat([site]));
    for (const a of approvals.filter(x => x.web?.site === site)) {
      answer({ id: a.id, ok: true, allow_site: site });
      approvalsDone++;
      dropApproval(a.id);
    }
  }

  function approve(ok) {
    if (!approval || tooSoon()) return;
    answer({ id: approval.id, ok: ok });
    approvalsDone++;
    dropApproval(approval.id);
  }
  function dropApproval(id) {
    if (!approvals.some(a => a.id === id)) return;
    approvals = approvals.filter(a => a.id !== id);
    approvalAt = Date.now();
    if (!approvals.length) approvalsDone = 0;
  }
  function stopCall(id) { answer({ stop: id }); }   // Stop on one row

  function stop() {
    if (!busy) return;
    keyLookup.running = false;
    if (searchLookup.then) searchStatus = "";
    searchLookup.then = null;
    pending = null;
    agentUp = false;
    giveBack(follows);
    follows = [];
    agent.running = false;
    flushReveal();
    push({ kind: "note", text: "Stopped" });
    busy = false; closeTurn();
  }

  // ---- screenshots ----
  // what: "window" (focused window) or "screen" (focused monitor). The panel steps aside while it is open.
  property var lastWindow: null
  property var shotDone: null
  property var shotFail: null
  property string shotWhat: ""
  property bool reopen: false
  property var kept: null            // open cards and scroll position, for the panel that comes back after a screenshot
  function capture(what, done, fail) {
    if (shot.running || shotInfo.running) { fail("busy"); return; }
    shotWhat = what; shotDone = done; shotFail = fail;
    reopen = panelOpen && !stages;
    if (stages) api.hideSheet(true);   // back in finishShot, contents kept
    else if (panelOpen) api.closePanel();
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
    if (reopen) api.openPanel("Chat", "panel");
    if (stages) api.hideSheet(false);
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
        s.folder = j.folder ?? "~"; s.folderFiles = []; s.folderSkipped = [];
        s.loadFolder(s.folder);
        s.items = j.items.filter(it => !(it.kind === "tool" && it.name === "done")).map(s.tagged);
        s.tokens = 0;
      }
    }
  }

  // ---- settings page ----
  function authHint(msg) {
    if (!/\b401\b|unauthori[sz]ed/i.test(msg)) return "";
    return turnHasKey ? "\nThe server refused the API key saved for " + keyUrl(baseUrl) + "."
                      : "\nNo API key is saved for " + keyUrl(baseUrl) + ". Save one in Settings (with this provider selected).";
  }
  // Check = GET /models with the key saved for the edited provider's URL (servers such as OpenRouter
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
      checkProc.provider = s.editing.name;
      checkProc.request = JSON.stringify({ base_url: s.editing.baseUrl, api_key: k || null });
      checkProc.command = s.agentCmd(["models", "--config", "-"]);
      checkProc.running = true;
    }
  }
  property Process checkProc: Process {
    property string request: ""
    property bool hasKey: false
    property string provider: ""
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
      if (j?.models) {
        const c = Object.assign({}, s.catalogs); c[checkProc.provider] = j.models.slice().sort();
        c["@reasoning"] = Object.assign({}, c["@reasoning"], { [checkProc.provider]: j.reasoning ?? {} });
        c["@decision"] = Object.assign({}, c["@decision"], { [checkProc.provider]: j.decision ?? [] }); s.catalogs = c; s.saveCatalogs();
      }
      s.status = j?.models ? "Connected · " + j.models.length + " models · " + key
                           : "Cannot connect · " + key + (err ? " · " + err : "");
    }
  }

  // Check now for the judge: one sample call through `judge-test`; remembers whether logprobs came back
  function setAutoApprove(on) { api.set("autoApprove", on); }
  function judgeCheck() {
    if (!judgeModel) { judgeStatus = "No decision model: Fetch list on a provider that has one"; return; }
    judgeStatus = "Checking…";
    judgeCk.out = "";
    judgeCk.command = ["secret-tool", "lookup", "service", "irori-ai", "url", keyUrl(judgeModel.baseUrl)];
    judgeCk.running = true;
  }
  property Process judgeCk: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: judgeCk.out = text.trim() }
    onExited: {
      let k = judgeCk.out;
      if (!k) { keyFile.reload(); k = keyFile.text().trim(); }
      const c = s.judgeConfig(k); c.enabled = true;
      judgeProc.who = s.judgeModel.provider + "/" + s.judgeModel.id;
      judgeProc.request = JSON.stringify({ judge: c });
      judgeProc.command = s.agentCmd(["judge-test", "--config", "-"]);
      judgeProc.running = true;
    }
  }
  property Process judgeProc: Process {
    property string request: ""
    property string who: ""
    stdinEnabled: true
    onStarted: { write(request); request = ""; stdinEnabled = false; }
    onRunningChanged: if (!running) stdinEnabled = true
    stderr: StdioCollector { id: judgeErr }
    stdout: StdioCollector { id: judgeOut }
    onExited: {
      let j = null;
      try { j = JSON.parse(judgeOut.text); } catch (x) {}
      if (!j) { s.judgeStatus = "Failed · " + judgeErr.text.trim().replace(/^irori-agent: /, "").split("\n")[0].slice(0, 140); return; }
      s.judgeStatus = (j.safe ? "safe" : "unsafe") + (j.p !== null && j.p !== undefined ? " " + Math.round(j.p * 100) + "%" : " (no logprobs)")
        + " · " + (j.ms / 1000).toFixed(1) + " s";
    }
  }

  // ---- web search: the service's key and Check now ----
  // The keyring, else ~/.config/irori/search-key-<id>; never ai-key, which belongs to another company's server.
  property string searchStatus: ""
  property bool searchKeySaved: false
  function findSearchKey(then) {
    if (searchLookup.then) searchStatus = "";   // a send takes over Check now's lookup
    searchLookup.then = then;
    if (searchLookup.running) return;   // onExited looks again if the service changed meanwhile
    searchLookup.out = ""; searchLookup.url = search.url;
    searchLookup.command = ["secret-tool", "lookup", "service", "irori-ai", "url", search.url];
    searchLookup.running = true;
  }
  property Process searchLookup: Process {
    property string out: ""
    property string url: ""
    property var then: null
    stdout: StdioCollector { onStreamFinished: searchLookup.out = text.trim() }
    onExited: {
      if (s.search && s.search.url !== searchLookup.url) { const again = searchLookup.then; searchLookup.then = null; Qt.callLater(s.findSearchKey, again); return; }
      let k = searchLookup.out;
      if (!k && s.search) { searchFile.reload(); k = searchFile.text().trim(); }
      searchLookup.out = "";
      s.searchKeySaved = !!k;
      const f = searchLookup.then;
      searchLookup.then = null;
      if (f) f(k);
    }
  }
  property FileView searchFile: FileView {
    path: Quickshell.env("HOME") + "/.config/irori/search-key-" + (s.search?.id ?? "none")
    blockAllReads: true   // blockLoading would return the old key right after reload()
    printErrors: false
  }
  function refreshSearchKey() { if (search && !searchLookup.running) findSearchKey(null); }
  function searchCheck() {
    if (!search || busy) { searchStatus = busy ? "Busy: try after this turn" : ""; return; }
    findSearchKey(k => {
      if (!k || !search) { searchStatus = "No key saved"; return; }
      searchProc.request = JSON.stringify({ search: { service: search.id, key: k } });
      searchProc.command = agentCmd(["search-test", "--config", "-"]);
      searchProc.running = true;
    });
    searchStatus = "Checking…";
  }
  property Process searchProc: Process {
    property string request: ""
    stdinEnabled: true
    onStarted: { write(request); request = ""; stdinEnabled = false; }
    onRunningChanged: if (!running) stdinEnabled = true
    stderr: StdioCollector { id: searchErr }
    stdout: StdioCollector { id: searchOut }
    onExited: {
      let j = null;
      try { j = JSON.parse(searchOut.text); } catch (x) {}
      s.searchStatus = j ? "Works · " + j.results + " results"
        : searchErr.text.trim().replace(/^irori-agent: /, "").split("\n")[0].slice(0, 140) || "Failed";
    }
  }

  function saveSearchKey(key) {
    if (!search) return;
    searchStatus = "";
    keySave.search = true;
    keySave.key = key.trim(); keySave.url = search.url;
    keySave.command = ["secret-tool", "store", "--label=irori AI", "service", "irori-ai", "url", search.url];
    keySave.running = true;
  }
  // The key goes over stdin, never on a command line.
  function saveKey(key) {
    const url = keyUrl(editing.baseUrl);
    if (!url) { status = "Set the base URL first, then save the key"; return; }
    keySave.search = false;
    keySave.key = key.trim(); keySave.url = url;
    keySave.command = ["secret-tool", "store", "--label=irori AI", "service", "irori-ai", "url", url];
    keySave.running = true;
  }
  property Process keySave: Process {
    property string key: ""
    property string url: ""
    stdinEnabled: true
    property bool search: false   // a search service's key, not a provider's
    onStarted: { write(key); key = ""; stdinEnabled = false; }
    onRunningChanged: if (!running) stdinEnabled = true
    onExited: code => {
      if (!keySave.search) { s.status = code === 0 ? "Key saved for " + keySave.url : "Could not save the key (no Secret Service? Use ~/.config/irori/ai-key)"; return; }
      if (code === 0) { s.searchKeySaved = true; s.searchStatus = "Key saved"; }
      else s.searchStatus = "Not saved: no keyring?";
    }
  }

  // a tool row's arguments and result, for the detail card's Copy
  function copyTool(it) {
    let a = it.args, r = it.result;
    try { a = JSON.parse(a); } catch (x) {}
    try { r = JSON.parse(r); } catch (x) {}
    Quickshell.execDetached(["wl-copy", "--", JSON.stringify({ tool: it.name, args: a, result: r ?? null }, null, 2)]);
  }
  // colored code from `irori-agent highlight`, by language + code (a few dozen at most)
  property var hlCache: ({})
  function cacheHl(key, html) {
    if (Object.keys(hlCache).length >= 64) hlCache = {};
    hlCache[key] = html;
  }
  // ---- whole conversation as Markdown (Copy all / Save) ----
  property string flash: ""          // "Copied" / "Saved: path", shown 3 s in the bottom row
  property Timer flashT: Timer { interval: 3000; onTriggered: s.flash = "" }
  function showFlash(t) { flash = t; flashT.restart(); }
  function title() { return items.find(it => it.kind === "user")?.text.split("\n")[0] || "New chat"; }
  function markdown() {
    flushReveal();
    const out = ["# " + title(), "", Qt.formatDateTime(new Date(), "yyyy-MM-dd hh:mm") + " · " + model + " (" + providerName + ")"];
    let last = "";
    for (const it of items) {
      const head = it.kind === "user" ? "You" : it.kind === "reasoning" ? last : "AI";
      if (head !== last) { out.push("", "## " + head, ""); last = head; }
      switch (it.kind) {
      case "user": out.push(it.text + (it.images ? "\n\n[screenshot ×" + it.images + "]" : "")); break;
      case "assistant": out.push(it.text, ""); break;
      case "tool": out.push((it.sub ? "  " : "") + "- " + describe(it.name, it.args) + " `" + it.name + "`"); break;
      case "plan": for (const st of it.steps ?? []) out.push("- [" + (st.status === "done" ? "x" : " ") + "] " + st.text); break;
      case "error": case "note": out.push("", "> " + it.text); break;
      case "report": out.push("", "**Progress · step " + it.step + "**"); break;
      }
    }
    return out.join("\n").replace(/\n{3,}/g, "\n\n").trim() + "\n";
  }
  function copyAll() { if (items.length) { copyText(markdown()); showFlash("Copied"); } }
  function saveAll() {
    if (!items.length) return;
    const slug = title().toLowerCase().replace(/[\s\/\\:*?"<>|#.]+/g, "-").replace(/^-|-$/g, "").slice(0, 40) || "chat";
    saveProc.command = ["sh", "-c", 'd="$HOME/Documents/irori-ai"; mkdir -p "$d" || exit 1; f="$d/$1.md"; n=2; '
      + 'while [ -e "$f" ]; do f="$d/$1-$n.md"; n=$((n+1)); done; printf %s "$2" > "$f" && printf %s "$f"',
      "sh", Qt.formatDateTime(new Date(), "yyyy-MM-dd-hhmm") + "-" + slug, markdown()];
    saveProc.running = true;
  }
  property Process saveProc: Process {
    stdout: StdioCollector { id: saveOut }
    onExited: code => s.showFlash(code === 0 ? "Saved: " + saveOut.text.replace(Quickshell.env("HOME"), "~") : "Could not save")
  }
  function copyText(t) { Quickshell.execDetached(["wl-copy", "--", t]); }
  function copyLast() {
    flushReveal();
    const a = items.slice().reverse().find(it => it.kind === "assistant");
    if (a) Quickshell.execDetached(["wl-copy", "--", a.text]);
  }
}
