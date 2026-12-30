import QtQuick
import Quickshell
import Quickshell.Io

// One conversation: Main, a Sub Project's chat, or a thread. A send starts one irori-agent process for the turn (JSON Lines both
// ways): it streams text, reasoning and tool rows, asks for screenshots (`capture`, taken by State so the
// panel can step out of the picture) and for approvals. Closing the panel does not stop a turn; the Stop
// button does (the process is killed). Power: nothing runs between turns. The key is read from the Secret
// Service per send. Settings and what all conversations share live in State (`s`).
QtObject {
  id: c
  required property var s
  property bool isMain: false
  property bool isProject: false     // a Sub Project's chat
  readonly property bool manager: isMain || isProject   // hands work to threads
  property string projectId: ""      // the Sub Project it works for (its own id for a project's chat); "": Main
  property string conversation: ""
  property string name: ""           // a thread's title ("" for a new one: the first words stand in)
  // in front of the user: it types replies out and marks nothing as unread
  readonly property bool shown: s.panelOpen && (isMain || s.current === c || s.project === c)

  // Conversation as the panel draws it: {kind: user|assistant|reasoning|tool|plan|error|note, text, name, args, ok, result, id, steps}
  property var items: []
  property bool loaded: false
  property bool busy: false
  property bool queued: false        // waiting for a free place (State.pump)
  property bool stopped: false       // taken out of the queue
  property bool failed: false        // the last turn ended with an error
  property bool then: false          // Main goes on once this thread finishes
  property bool unread: false
  property int tokens: 0
  property int ctxUsed: 0            // prompt size of the last round, and the model's window (0: unknown)
  property int ctxWindow: 0
  property var attachments: []       // [{path, label}] taken with Ctrl+1 / Ctrl+2, sent with the next question
  // Tools waiting for the user's OK, oldest first: {id, name, args, ...}. The panel shows the first one.
  property var approvals: []
  readonly property var approval: approvals[0] ?? null
  property int approvalsDone: 0      // answered since the queue was last empty ("2 of 3")
  property real approvalAt: 0        // when the shown card came up, or the last one was answered
  // a press right after a card changed was meant for what was there before
  function tooSoon() { return Date.now() - approvalAt < 500; }
  property bool idle: false          // the AI itself waits for a card or a running call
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

  // Status line while a turn runs (Panel draws it): what the agent is doing, round n of max
  property string activity: ""
  readonly property string statusText: {
    if (!busy) return "";
    const n = approvals.length;
    const r = items.filter(it => it.kind === "tool" && it.ok === undefined && it.phase === "running" && !it.fresh && it.name !== "run_code").length;
    if (idle) return n ? "Waiting for your answer" : "Waiting for " + (r > 1 ? r + " running tools" : "a running tool");
    if (n) return activity + " · " + n + " waiting for you";
    return activity + (r && (activity === "Thinking" || activity === "Writing") ? " · " + r + " running" : "");
  }
  // A new call shows up only once it has run 200 ms, so one that returns at once doesn't flash
  property Timer freshT: Timer { onTriggered: c.unfresh() }
  function unfresh() {
    const now = Date.now();
    let next = 0;
    items = items.map(it => {
      if (!it.fresh) return it;
      const left = it.since + 200 - now;
      if (left <= 0) return Object.assign({}, it, { fresh: false });
      next = next ? Math.min(next, left) : left;
      return it;
    });
    if (next) { freshT.interval = next; freshT.start(); }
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
    running: c.shown && c.s.textMode === "char" && c.revealing   // only while someone can see it
    onTriggered: c.typeTick()
  }
  function typeTick() {
    const cur = items[revealAt].text.length, left = revealFull.length - cur;
    if (left <= 0) return;
    let n = cur + Math.max(1, Math.ceil(left / 90));   // >= 60 chars/s; any backlog clears in ~1.5 s
    const u = revealFull.charCodeAt(n);
    if (u >= 0xDC00 && u <= 0xDFFF) n++;              // never split a surrogate pair
    patch(revealAt, { text: revealFull.slice(0, n) });
  }
  function flushReveal() {
    if (revealAt >= 0 && revealAt < items.length && items[revealAt].text !== revealFull) patch(revealAt, { text: revealFull });
  }
  onShownChanged: if (!shown) flushReveal()
  function addText(d) {
    if (streamAt < 0) {
      flushReveal();
      streamAt = push({ kind: "assistant", text: "", via: turnVia });
      revealAt = streamAt; revealFull = "";
    }
    revealFull += d;
    if (!shown || s.textMode === "raw") patch(streamAt, { text: revealFull });
    else if (s.textMode === "line") {
      const k = revealFull.lastIndexOf("\n");
      if (k >= 0 && k + 1 > items[streamAt].text.length) patch(streamAt, { text: revealFull.slice(0, k + 1) });
    }
  }
  // a reply is over (a tool, thinking, the next round or the end): line mode shows its last line
  function endOfReply() { if (s.textMode !== "char") flushReveal(); }

  property int streamAt: -1          // index of the assistant item being streamed into
  property int thinkAt: -1           // index of the reasoning item being streamed into
  property var pending: null         // the request waiting for the key lookup
  property string errText: ""

  function tagged(item) { item.uid = ++s.uids; return item; }   // names the row for the panel, so it is updated, not rebuilt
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
    const copy = items.slice();
    copy[i] = Object.assign({}, copy[i], f);
    items = copy;
  }

  // ---- the saved conversation ----
  function load() {
    if (!conversation || busy || showProc.running) return;
    showProc.command = s.agentCmd(["show", conversation]);
    showProc.running = true;
  }
  property Process showProc: Process {
    stdout: StdioCollector {
      onStreamFinished: {
        let j = null;
        try { j = JSON.parse(text); } catch (x) {}
        if (!j?.items) return;
        // sent before the records were read (its turn waits for them, see send): they go above it
        if (!c.loaded && c.items.length) {
          c.items = j.items.filter(it => !(it.kind === "tool" && it.name === "done")).map(c.tagged).concat(c.items);
          c.loaded = true;
          return;
        }
        if (c.busy) return;
        c.flushReveal(); c.revealAt = -1; c.revealFull = ""; c.planAt = -1;
        c.folder = j.folder ?? "~"; c.folderFiles = []; c.folderSkipped = [];
        c.items = j.items.filter(it => !(it.kind === "tool" && it.name === "done")).map(c.tagged);
        c.tokens = 0; c.loaded = true;
        if (c.s.panelOpen) c.loadFolder(c.folder);
      }
    }
    onExited: if (c.pending) c.keyLookup.running = true;   // a question sent meanwhile
  }

  // ---- current folder ----
  function takeFolder(j) { folder = j.path; folderFiles = j.files ?? []; folderSkipped = j.skipped ?? []; folderError = ""; }
  // Sets the chat's folder (used from the next question) and lists what it would read there
  function loadFolder(path) {
    path = String(path ?? "").trim();
    if (busy || !path || folderProc.running) return;
    folderProc.command = s.agentCmd(["folder", path]);
    folderProc.running = true;
  }
  property Process folderProc: Process {
    stdout: StdioCollector {
      onStreamFinished: {
        let j = null;
        try { j = JSON.parse(text); } catch (x) {}
        if (!j?.path) return;
        c.takeFolder(j);
        c.folderRecent = j.recent ?? [];
      }
    }
    stderr: StdioCollector { id: folderErr }
    onExited: code => { if (code !== 0) c.folderError = folderErr.text.trim().split("\n").pop().replace(/^irori-agent: /, ""); }
  }

  // ---- sending ----
  function send(text) {
    text = (text || "").trim();
    if (!text && attachments.length === 0) return false;
    // "/compact [what to keep]" is for the agent, not the model: no bubble, and not during a turn
    const command = /^\/compact(\s|$)/.test(text);
    if (command && (busy || queued || !conversation)) return false;
    if (busy) { followUp(text); return true; }
    if (queued) { s.enqueue(c, text); return true; }   // after its task, which still waits
    // "(system) …" wakes Main for a finished thread; "[from Main] …" is Main's task to a thread
    const fromMain = text.startsWith("[from Main] ");
    if (!text.startsWith("(system)") && !command) push({ kind: "user", text: fromMain ? text.slice(12) : text, from: fromMain ? "Main" : "", images: attachments.length });
    pending = { conversation: conversation, text: text, folder: folder, project: projectId,
      attachments: command ? [] : attachments.map(a => ({ path: a.path, mime: "image/jpeg" })) };
    if (!command) attachments = [];
    flushReveal();
    busy = true; queued = false; stopped = false; failed = false; streamAt = -1; thinkAt = -1; errText = ""; planAt = -1;
    turnVia = s.model + " · " + s.providerName;
    activity = "Thinking"; stepN = 0; reportStep = 0; startedAt = Date.now(); turnTokens = 0;
    keyLookup.command = ["secret-tool", "lookup", "service", "irori-ai", "url", s.keyUrl(s.baseUrl)];
    // after the records are read: they must not hold this turn, or come in over it once it is done
    if (!showProc.running) keyLookup.running = true;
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

  // 1. key for this base URL (Secret Service; ~/.config/irori/ai-key as a fallback on machines without one)
  property Process keyLookup: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: c.keyLookup.out = text.trim() }
    onExited: {
      if (c.keyLookup.out) { c.startTurn(c.keyLookup.out); return; }
      c.s.keyFile.reload();
      c.startTurn(c.s.keyFile.text().trim());
    }
  }

  // 2. the turn
  property bool turnHasKey: false
  property var judgeKeys: []      // [judge, reviewer]
  property string turnKey: ""
  // a judge or reviewer on another endpoint needs that endpoint's key (looked up only when auto-approval is on)
  function startTurn(key) {
    if (!pending) { busy = false; return; }
    turnKey = key;
    const own = s.autoApprove ? s.judgeUrls().map(u => u && u !== s.keyUrl(s.baseUrl) ? u : "") : ["", ""];
    if (own.some(u => u)) {
      judgeKeyLookup.command = s.keyCmd(own);
      judgeKeyLookup.running = true;
      return;
    }
    launch(key, [key, key]);
  }
  property Process judgeKeyLookup: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: c.judgeKeyLookup.out = text }
    onExited: {
      const found = c.judgeKeyLookup.out.split("\n");
      // same endpoint as the chat: the chat's key
      c.launch(c.turnKey, c.s.judgeUrls().map((u, i) => u === c.s.keyUrl(c.s.baseUrl) ? c.turnKey : found[i] ?? ""));
    }
  }
  function launch(key, jkeys) {
    if (!pending) { busy = false; return; }
    turnHasKey = !!key;
    judgeKeys = jkeys;
    if (!s.search) { go(""); return; }
    searchKeyLookup.out = "";
    searchKeyLookup.command = ["secret-tool", "lookup", "service", "irori-ai", "url", s.search.url];
    searchKeyLookup.running = true;
  }
  property Process searchKeyLookup: Process {
    property string out: ""
    stdout: StdioCollector { onStreamFinished: c.searchKeyLookup.out = text.trim() }
    onExited: {
      let k = c.searchKeyLookup.out;
      if (!k && c.s.search) { c.s.searchFile.reload(); k = c.s.searchFile.text().trim(); }
      c.searchKeyLookup.out = "";
      c.s.searchKeySaved = !!k;
      c.go(k);
    }
  }
  function go(searchKey) {
    if (!pending) { busy = false; return; }
    const req = Object.assign({}, pending, { config: s.config(turnKey, searchKey, judgeKeys[0], judgeKeys[1]) });
    pending = null; judgeKeys = []; turnKey = "";
    agent.request = JSON.stringify(req);
    agent.command = s.agentCmd(["turn"]);
    agent.running = true;
  }

  property Process agent: Process {
    property string request: ""
    stdinEnabled: true
    onStarted: {
      write(request + "\n");
      c.follows.forEach(c.writeFollow);
      c.agentUp = true;
    }
    stdout: SplitParser { onRead: line => c.onEvent(line) }
    stderr: StdioCollector { onStreamFinished: if (text.trim()) c.errText = text.trim().split("\n").pop() }
    onExited: (code, status) => {
      const ran = c.busy;
      if (c.busy && code !== 0 && c.errText && !c.failed) {   // failed: its error event was shown
        c.push({ kind: "error", text: c.errText + c.authHint(c.errText) }); c.failed = true; }
      c.agentUp = false;
      c.busy = false; c.closeTurn();
      if (!c.shown) c.unread = true;
      const left = c.follows;
      c.follows = [];
      if (left.length) {
        if (code === 0) c.sendLeft(left);
        else c.giveBack(left);
      }
      if (ran && !c.busy) c.s.turnOver(c);
    }
  }

  function answer(obj) { if (agent.running) agent.write(JSON.stringify(obj) + "\n"); }

  function authHint(msg) {
    if (!/\b401\b|unauthori[sz]ed/i.test(msg)) return "";
    return turnHasKey ? "\nThe server refused the API key saved for " + s.keyUrl(s.baseUrl) + "."
                      : "\nNo API key is saved for " + s.keyUrl(s.baseUrl) + ". Save one in Settings (with this provider selected).";
  }

  function onEvent(line) {
    let e = null;
    try { e = JSON.parse(line); } catch (x) { return; }
    if (["step", "reasoning", "text"].includes(e.ev) || (e.ev === "tool" && !e.in)) idle = false;
    switch (e.ev) {
    case "start": conversation = e.conversation; break;
    case "start_thread": s.startThread(e, c); break;
    case "project": s.loadThreads(); break;           // create_project
    case "consulted": s.consulted(e); break;          // ask_project, shown in the asked chat too
    case "message_thread": s.messageThread(e.id, e.text, e.project); break;
    case "folder":      // at the start of a turn, and after change_folder
      takeFolder(e);
      if (e.note) push({ kind: "note", text: e.note });
      if (e.handover) push({ kind: "handover", folder: e.path, text: e.handover });
      break;
    case "scratch": s.scratchUsed = e.used; break;   // after run_shell / the turn: how full the shell's /tmp is
    case "follow":      // the model has it now: an ordinary message, where it arrived
      follows = follows.filter(f => f.id !== e.id);
      endOfReply();
      streamAt = -1; thinkAt = -1;
      push({ kind: "user", text: e.text.replace(/^\[from Main\] /, ""), from: e.text.startsWith("[from Main] ") ? "Main" : "", images: e.images ?? 0, follow: true });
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
        if (!shown) unread = true;
        addText(e.d.replace(/^\n+/, ""));
      } else addText(e.d);
      break;
    case "tool": {
      const row = { kind: "tool", id: e.id, name: e.name, args: JSON.stringify(e.args), sub: e.in === "run_code", of: e.of,
                    phase: e.phase ?? "running", since: Date.now(), step: items[rowOf(e.of)]?.step ?? stepN, fresh: true };
      if (!freshT.running) { freshT.interval = 200; freshT.start(); }
      if (row.sub) { pushSub(row); break; }
      endOfReply();
      streamAt = -1; thinkAt = -1;
      activity = s.describe(e.name, e.args);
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
    case "usage": tokens += e.total; turnTokens += e.total; ctxUsed = e.prompt; break;
    case "compacting": activity = "Compacting the conversation"; break;
    case "compacted":
      if (e.summary) { push({ kind: "compacted", text: e.summary, before: e.before, after: e.after }); if (ctxUsed) ctxUsed = Math.max(e.after, ctxUsed - e.before + e.after); }
      else push({ kind: "note", text: "Nothing to compact yet" });
      break;
    case "capture":
      activity = e.what === "screen" ? "Looking at the screen" : "Looking at the window";
      s.capture(e.what, path => answer({ id: e.id, path: path, window: s.lastWindow }),
                err => answer({ id: e.id, error: err })); break;
    case "tools":       // irori's AI tool definitions (api.tools); the agent picks which ones the model sees
      answer({ id: e.id, tools: s.api.tools ? s.api.tools.list({}) : [] }); break;
    case "call_tool":   // the agent asked the user in the panel already when irori would have asked (confirmed)
      activity = "Running " + e.name.replace("__", ".");
      s.api.tools.call(e.name, e.args ?? {}, { confirmed: e.confirmed === true, caller: "AI" },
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
                   stdin: e.shell && typeof e.args?.stdin === "string" ? e.args.stdin : "",
                   command: e.shell ? (e.args?.command ?? "") + (e.args?.cwd || folder !== "~" ? "   (in " + (e.args?.cwd || folder) + ")" : "") : "" }]);
      s.needsUser(c);
      break;
    case "error": push({ kind: "error", text: e.message + authHint(e.message) }); errText = ""; failed = true; break;
    case "end": {
      endOfReply();
      ctxWindow = e.context ?? 0;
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
    s.api.set("shellAllow", s.shellAllow.concat(add.filter(p => !s.shellAllow.includes(p))));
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
    if (!s.webAllow.includes(site)) s.api.set("webAllow", s.webAllow.concat([site]));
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
    if (queued) { queued = false; stopped = true; s.dequeue(c); return; }
    if (!busy) return;
    keyLookup.running = false;
    searchKeyLookup.running = false;
    pending = null;
    agentUp = false;
    giveBack(follows);
    follows = [];
    then = false;   // the user stopped it: nothing to go on with
    agent.running = false;
    flushReveal();
    push({ kind: "note", text: "Stopped" });
    busy = false; stopped = true; closeTurn();
    s.turnOver(c);
  }

  // Ctrl+1 / Ctrl+2 in the panel: attach to the next question
  function attach(what) {
    if (s.blind) return;
    s.capture(what, path => { attachments = attachments.concat([{ path: path, label: what === "window" ? (s.lastWindow?.title ?? "window") : "screen" }]); },
              err => push({ kind: "error", text: "Screenshot failed: " + err }));
  }
  function detach(i) { const a = attachments.slice(); a.splice(i, 1); attachments = a; }

  // ---- whole conversation as Markdown (Copy all / Save) ----
  function title() { return isMain ? "Main" : name || (items.find(it => it.kind === "user")?.text.split("\n")[0] || "New thread"); }
  function markdown() {
    flushReveal();
    const out = ["# " + title(), "", Qt.formatDateTime(new Date(), "yyyy-MM-dd hh:mm") + " · " + s.model + " (" + s.providerName + ")"];
    let last = "";
    for (const it of items) {
      const head = it.kind === "user" ? (it.from || "You") : it.kind === "reasoning" ? last : "AI";
      if (head !== last) { out.push("", "## " + head, ""); last = head; }
      switch (it.kind) {
      case "user": out.push(it.text + (it.images ? "\n\n[screenshot ×" + it.images + "]" : "")); break;
      case "assistant": out.push(it.text, ""); break;
      case "tool": out.push((it.sub ? "  " : "") + "- " + s.describe(it.name, it.args) + " `" + it.name + "`"); break;
      case "plan": for (const st of it.steps ?? []) out.push("- [" + (st.status === "done" ? "x" : " ") + "] " + st.text); break;
      case "error": case "note": out.push("", "> " + it.text); break;
      case "report": out.push("", "**Progress · step " + it.step + "**"); break;
      case "asked": out.push("", "> Asked by " + it.from + ": " + it.question, "> " + it.answer); break;
      case "compacted": out.push("", "> Compacted. Summary:", "", it.text); break;
      }
    }
    return out.join("\n").replace(/\n{3,}/g, "\n\n").trim() + "\n";
  }
  function copyAll() { if (items.length) { s.copyText(markdown()); s.showFlash("Copied"); } }
  function saveAll() {
    if (!items.length) return;
    const slug = title().toLowerCase().replace(/[\s\/\\:*?"<>|#.]+/g, "-").replace(/^-|-$/g, "").slice(0, 40) || "chat";
    s.save(Qt.formatDateTime(new Date(), "yyyy-MM-dd-hhmm") + "-" + slug, markdown());
  }
  function copyLast() {
    flushReveal();
    const a = items.slice().reverse().find(it => it.kind === "assistant");
    if (a) s.copyText(a.text);
  }
}
