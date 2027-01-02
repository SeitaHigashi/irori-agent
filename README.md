# irori-agent

An AI agent panel for [irori](https://github.com/SeitaHigashi/irori). It talks to any OpenAI-compatible
server (a local llama.cpp / llama-swap first), looks at the screen when it decides it needs to, reads
windows, the clipboard and the web, and remembers facts between conversations.

Two parts in one repository:

| Part | What |
|---|---|
| `plugin.json`, `*.qml` | the irori plugin (id `ai`): the Chat panel (Main and its threads), a right-island element, settings |
| `agent/` | `irori-agent`, a Rust CLI started once per turn; the loop and tools come from [gotoku](https://github.com/SeitaHigashi/gotoku) |

## Main and threads

The panel opens on **Main**, one conversation that never ends. It does small things itself and starts a **thread** for
longer work (`start_thread`; it has no shell or file tools of its own). Each thread is a conversation that runs its own
`irori-agent turn`; its last reply is the report, shown on the card in Main; when a thread Main (or a project) started or wrote to finishes, that
chat is called once and tells you the result in a line or two (not after your own words to a thread, or after Stop). At most "Threads at once" (Settings, 2) run
together, one per folder (home aside); the rest wait as Queued. `message_thread` and `read_thread` follow a thread up.
The list (`irori-agent threads`) has each one's state and report. Text Main writes to a thread starts with `[from Main] `
and is never taken as the user's words by the judge. Chats from earlier versions appear as finished threads.

**From the launcher.** `ai <request>` + Enter, or Ctrl+Enter with anything typed (plain Enter when no app or window matches), sends the request to Main without
opening the chat (irori with `launcher.ask`; older irori ignores it). The answer's first lines come as a toast; its
Open button shows Main. No toast while the chat is open.

**/compact.** `/compact [what to keep]` in the input, and by itself after a reply once the conversation passes 70% of the
model's window (Main and project chats also once the talk itself passes about 8K tokens): everything but the last 4 exchanges
(fewer in Main and project chats when those are long) is summarized (gotoku's `compact`). The messages stay on screen under a
divider; the model is sent the summary instead.

**Handing work out.** Main and project chats do only what a call or two finishes: each turn they have 2 `web_search` /
`web_fetch` calls together, and are told to start a thread past that.

**Sub Projects.** A project is a chat like Main with its own threads, folder, instructions and memories (Main's memories are
used there too). Make one with "+ New" in the tree, or ask Main. Main hands work to a project (`assign_project`); any of
these chats can ask another what it knows (`ask_project`): one model call without tools over that chat's talk, memories and
thread reports, shown as a card in both. Archiving a project hides it and its threads; nothing is deleted.

## How a turn runs

The panel starts `irori-agent turn` and writes the request (question, conversation id, settings, key) as
one JSON line on stdin. The agent streams JSON Lines events back on stdout:

| Event | Meaning |
|---|---|
| `project` | `create_project` made one |
| `consulted` | `ask_project` asked chat `id`: `from`, `question`, `answer` |
| `compacting` / `compacted` | a compaction started / is done (`summary`, `before`, `after` tokens; none of them: nothing to compact) |
| `start` | conversation id |
| `start_thread` / `message_thread` | Main only: the panel runs the new thread (`id`, `title`, `task`, `folder`, `then`) / passes `text` on |
| `text` / `reasoning` | the `reply` tool's text as it streams / thinking (and any plain text outside `reply`) |
| `tool` / `result` | a tool call and its outcome (one row in the chat; calls from `run_code` carry `in` and `of`, its call id) |
| `phase` | how an unfinished call stands: `queued`, `asking` (its card is up), `running` |
| `step` / `report` | the round about to start (`n`); a progress report was asked for at round `n` (the next `text` gets a heading) |
| `idle` | the model has nothing else to do until a card is answered or a call finishes (`on: false`: over) |
| `capture` | "take a screenshot" (`what`: window / screen); the panel steps aside, runs grim, answers `{"id", "path"}` |
| `tools` | "list irori's AI tools"; the panel answers `{"id", "tools": [...]}` from `api.tools.list()` (MCP-shaped definitions) |
| `call_tool` | "run this irori tool" (`name`, `args`, `confirmed`); the panel answers `{"id", ok, text?, data?, error?}` from `api.tools.call()` |
| `folder` | the chat's folder and the instruction files read there (`path`, `files`, `skipped`, `note`); the request's `folder` sets it |
| `approve` | a state-changing tool waits for the user's OK; the panel answers `{"id", "ok"}`. Several can be open: the panel shows them one at a time |
| `withdraw` | an `approve` nobody waits for any more (`id`) |
| `usage`, `end`, `error` | tokens; end of turn (reason, steps, `context` window used, and the loop guards: `repairs`, `blocked`, `masked`); failure |

A turn has no step limit. After "Report every" rounds (Settings > Tools, default 10) without a `reply`, the model is
asked for a progress report and goes on; three rounds in a row in which no tool runs end the turn (`stalled`).

The model speaks to the user only through the `reply` tool, as often as it likes; plain text does not end
the turn (gotoku's `nudge`); `done` does, or a `reply` with `last: true` (when it is the round's only other call and
nothing is still open), so a finished answer is not given twice. `done` is refused until a reply has been given.

The panel can also send `{"stop": "<call id>"}`, which ends that one running call (Stop on a row).

Settings > Chat > Built-in prompts shows every prompt the agent writes itself (`irori-agent prompts`), built by the
same code as a turn; `⟦name⟧` marks what a turn fills in.

### Follow-ups

Enter while a turn runs sends the message into that turn: the panel writes `{"follow": "<id>", "text", "attachments"}`, and the
model gets it before its next round (a `follow` event). A `wait` or `done` that is waiting for results stops waiting, and the turn
does not end before the model has answered. `{"unfollow": "<id>"}` takes it back if the model does not have it yet (`unfollow`
event, `ok`). What a turn ended without is sent as the next one; what a stop or an error left goes back to the input.

### Calls that take time

A card nobody answered for 3 s, or a call that runs longer than 5 s, does not hold the model (`agent/src/work.rs`):
it gets `{"status": "waiting" | "running", "id"}` and goes on with work that does not depend on the result. The call runs
as soon as the user says yes, and its result arrives before the model's next round as a `[late results]` message.
`wait` waits for the next one (no polling, no rounds spent); `done` waits for all of them, then the model reports them.
The same call again while it is open starts nothing new. Stop takes back every card and ends what runs.

## irori's tools

irori (with its AI tool registry) lists the tools it and its plugins define; the agent picks what the model sees
with gotoku's `toolsearch`. While all definitions fit the *tool budget* (Settings, default 1500 tokens) each one is a
function of its own (`irori__volume_set`: `.` becomes `__` for OpenAI-compatible APIs). Past it the model gets the
`always` tools and the five best matches for the question, plus `tool_search` and `call_tool` for the rest. A tool
irori would ask about (policy `ask`) is approved in this panel and then run with `confirmed`, so the user answers once;
policy `auto` runs directly and `off` tools are not listed. With an irori that has no registry the list is empty and
the agent runs with its own tools only.

### Current folder and AGENTS.md

Every chat has a current folder, `~` at first. Pick another with the chip above the input (recent folders, or type a path),
or ask: the model has `change_folder` (no card). `run_shell` starts there and the file tools take paths relative to it.
When the model moves with a `summary` of where it stands, it goes on with a fresh context: it is sent only the instructions,
your last question and that summary. The chat and its history keep everything, with a divider and the summary where it moved.
Before each question the agent adds to its instructions `~/.config/irori/AGENTS.md`, then each folder's `AGENTS.md`
(`CLAUDE.md` where there is none) from the git repository's top down to the current folder; outside a repository only the
folder itself. Together they get at most 32 KiB and a quarter of the model's window, the nearest files first. A link out of
the repository is not followed, a temporary folder can't be chosen, and nothing in these files loosens a confirm card. Reading
a folder's file counts as reading this PC (see `web_fetch` below).

### Files

`read_file`, `write_file` and `edit_file` work on text files (Settings > Tools, on by default when the shell is). A read
returns lines (`offset`, `limit`) and where to go on, and runs without asking exactly when `cat` would (the allow list
below). A write to a real file always shows its diff on an Apply / Discard card; the judge's say is advice there. Nothing is written if the
file changed after the card appeared, and a file with an open card takes no second change. `edit_file` replaces text that must
occur exactly once (or `all`); `write_file` needs `overwrite` for an existing file. `/tmp` is the conversation's scratch
folder, written without a card inside bubblewrap, where everything else is read-only. Limits: 1 MB per written file, 6,000
characters per read (64 KB inside `run_code`).

### Artifacts

`~/.local/share/irori/artifacts/<name>/` is a folder shared by every chat that the AI reads and writes with no card:
the file tools, and writes of isolated shell commands (`run_shell` mounts it at the same path). A link in it that
leads outside is refused, nothing in it is read as `AGENTS.md`, the file tools keep the version they replaced (in
`~/.local/state/irori/ai/artifacts/`; shell overwrites and deletes cannot be undone), and it holds up to 1 GB.
Chats show a card for what was written; "Artifacts" lists them. Open runs HTML, SVG, PDF and unknown types in a
Chromium-type browser inside bubblewrap with no network, no home folder and a fresh profile, so a page cannot send
anything out (it also cannot load anything from outside). Pictures and text open in the usual app.

### Shell

`run_shell` runs a command line on the PC (Settings > Safety, on by default). The line is parsed by the agent, not a
shell: words, quotes, the joins `|`, `||`, `&&`, `;` and newlines, and the redirections `>`, `>>`, `<`, `2>`, `2>&1`; `&`, `$( )`
and backquotes are refused and nothing is expanded. When every command is in the allow list it runs without asking,
inside bubblewrap with `/` read-only. Unless every program on the line only asks the system or filters text (`ps`,
`systemctl`, `journalctl`, `grep`, `rg` ...; `OPEN` in `agent/src/shell.rs`), it also gets no network, no other
processes and no daemon sockets, so `git` can't reach them through a program it starts. Programs you added to the list
yourself (other than `git`) are not cut off, so an allowed `ssh` can reach the network without asking, including with
data the AI has read. `curl` is the exception: it always asks, the judge only advises, and it can't be allowed. A plain
read-only `curl` (only `-s -S -f -L -m -A`, piped into filters such as `jq` or `head`) is treated as opening a link
instead: irori fetches the page itself and pipes it without network. `run_shell` takes `stdin` (text, up to 1 MB) for the first
command; in code mode `web_fetch` with `raw: true` returns a page as sent, so a program can pipe it straight into
`jq` and the like. The card of a command that asks shows the input's size and first lines. An entry of one word (`ls`, `cat`) allows that program with any arguments; more
words (`git log`, `systemctl status`) allow only commands starting with them, where only `--user`, `--system`,
`--no-pager` and `-j` may come between. The default list is `PRESET` in `agent/src/shell.rs`; edit it in
Settings > Safety > Run without asking.

Anything else runs first in an isolated copy (bubblewrap 0.11+: `/` read-only, the home folder and the cwd as overlayfs, no
network, its own process list, and no daemon sockets in `/run` or nix). If it wrote files, the panel lists them on an Apply / Discard card and only Apply copies them to the real
files (with a *Reviewer* set, it may decide instead of the card). A folder to be deleted shows its file count and is kept if anything inside changed after the card
appeared. If it wrote nothing the result comes back without a card. A command that writes elsewhere
("Read-only file system") asks to run for real instead. `rg --pre`, `rg --hostname-bin` and `sort --compress-program` run other programs and
count as writes. Programs that need the network (`curl`, `git`, `nix`,
...) or the system (`sudo`, `systemctl`, `hyprctl` ...) can't be isolated and ask before running, as does everything
when overlayfs isn't available. Writes can't be allowed for good; "Always allow" (in effect at once) adds the other commands to the list (with their subcommand for
`git`, `systemctl`, `nmcli` and the like).
10 minutes (a running command has a Stop button on its row), 4,000 chars, 256 MB of changes.

### Code mode

With *tool mode* "code" (or "auto" once the definitions pass the tool budget) the model gets three tools, `run_code`,
`reply` and `done`. In `run_code` it writes JavaScript in which every other tool is a function (`irori.volume_set({level: 40})`,
`agent.web_fetch({url})`, `tools.search("words")`), so one round trip can look up, filter and act. The functions return
Promises and a call starts when it is made, so ordinary `await` / `Promise.all` code runs independent reads together;
`return {a: agent.web_fetch({url: A}), b: agent.web_fetch({url: B})}` also hands over each result on its own. The program
comes back when everything is there, or after 5 s (3 s when only a card is open) with what is ready; the rest comes later as
above. Up to four reads run at once; calls that change something or need an OK run one at a time, in call order. A result used
without `await` throws a message that says what to write. `agent.look_screen()` gives the code only `{ok, what, window}`; the picture
reaches the model after the result (or after the late result). There is no `plan` or `wait` tool here: `reply` takes an optional
`plan` (the same card), and `done` with calls still open waits for the next result and goes on with the turn. It runs in
an embedded QuickJS with no file, network or process access (10 s of JS time, 32 MB, 20 tool calls, 80,000
chars of output). The system prompt lists the functions as one-line signatures while those fit the tool budget (own tools first,
then `always` ones, then matches for the question) and the rest by name. `ask` tools still need the panel's OK. Tools are grouped by source (`agent/src/sources.rs`:
irori-agent's own, irori's registry); a new source such as an MCP server only implements `ToolSource`.

Nothing runs between turns. Closing the panel does not stop a turn; the Stop button kills it (Esc does not: irori closes the panel).
Conversations and memories are in `$XDG_STATE_HOME/irori/ai/agent.db` (images are never stored).

**Log turns for tuning** (Settings > Chat, off by default) writes each turn to
`$XDG_STATE_HOME/irori/ai/log/<day>/<time>-<conversation>.jsonl`: the prompts and replies, token counts, every tool call
(run_code's too), each approval with what the judge read and said and what you answered, retries and warnings. It holds
whatever the chat and the tools read; API keys are blanked and pictures written as type and size. Logs go after 30 days
(7 or 90), past 500 MB, or with their conversation. For example, what the judge held back and you allowed:

```sh
cat ~/.local/state/irori/ai/log/*/*.jsonl | jq -r 'select(.ev == "approval" and ((.judge.first.p // .judge.p) // 1) < .threshold and .answer == "allowed") | [(.judge.first.p // .judge.p), .name] | @tsv'
```

Other subcommands: `list`, `show <id>`, `folder [path]`, `delete <id>`, `prune <days>`, `models` (all take `--config '{...}'`).

## Install (Nix, home-manager)

```nix
programs.irori.plugins = [ inputs.irori-agent.packages.${pkgs.system}.default ];
```

Then turn it on in irori's Settings › Plugins. Without Nix: `cargo build --release` in `agent/`, put the
binary on `PATH` (or at `bin/irori-agent` in the plugin folder) and copy the QML files and
`plugin.json` to `~/.config/irori/plugins/ai/`.

Providers and models: a provider is a named endpoint + key (settings `providers`), and holds the
models switched on for chat, each with its reasoning effort. On the AI page of irori Settings (irori 0.20 or later), *Fetch list* reads the
provider's `GET /models` (cached in `~/.cache/irori/ai-models.json`); every model starts off, and the list is
searchable. The chosen model answers every turn. Where the server says whether a model takes images (llama.cpp /
llama-swap `props`, OpenRouter `architecture.input_modalities`), the model is told so; one that cannot gets no
`look_screen` and no screenshot buttons, and the list marks the ones that can with an eye. The chip under the input lists the switched-on models of all providers, flat (`current` remembers the
choice); Ctrl+P steps to the next. A model id may carry tags, `model:tag` (OpenRouter
`:free` / `:nitro`, Hugging Face `:cheapest`, Ollama versions): the *Tag* button on a switched-on model picks one from
the fetched list and any number of your own (typed once, kept in the provider's `tags`). irori only appends them to the
id; what they mean, and which go together, is up to the server. Older `profiles` (or the flat `baseUrl` / `model` keys) read as one provider each.

Auto approval (off by default; settings `autoApprove`, chip "Auto" / Ctrl+A in the panel): a call that would show a
confirm card first goes to a judge model (`judgeModel`): a decision model only, i.e. one whose `/models` entry has
`architecture.output_modalities` ["decisions"] (OpenRouter's TypeSafe Jev, llama-swap v262+ with llama.cpp decision
models such as `d1-2b`), or listed by hand in the provider's `decision` ids. It sees only the user's messages and the
call, is asked one typed question on `<base URL>/systemone` (OpenRouter: also `/api/alpha/decisions`), and the call runs
when P(safe) ≥ `judgeThreshold` (default 70%). Unsafe, errors and waits over 10 s show the card. Once a conversation has read something from this PC (a shell command, the screen, an
attachment, any irori or plugin tool), `web_fetch` shows its URL on a confirm card first, unless its site is allowed (settings `webAllow`, Settings > Safety, or "Always allow" on the card): an entry is a host (`docs.rs`, not its subdomains) or a host and a path (`github.com/me`), https only, and a redirect to a site that is not allowed is not followed. An address also opens as it is, without a card, when you typed it in the chat, `web_search` returned it as a result or an opened page holds it verbatim. For any other address, code first looks for what a link should not carry (not https, a user or port, a long query or letter run, key-like text, your home path) and shows the card with that reason; else the *Reviewer* is asked whether it fits your request and carries nothing from this PC. Doubt, no answer, no reviewer or auto approval off show the card. Destructive tools always ask, and so do file writes (but see *Reviewer*) and applying what an isolated shell command wrote; the judge still looks at them and its say shows on the card.

**Reviewer** (Settings > Safety > *Reviewer model*, none by default): an ordinary chat model for what the judge did not
let through (`reviewModel`; with *Judge model* set to None it is the only check). It reads all you wrote in the chat
(the latest 16,000 characters), your *Rules* (`reviewRules`, prose: places you trust, things to stop; the judge reads
them too) and the call, never the AI's text or tool results, and answers ALLOW or BLOCK with a reason. A blocked call
does not run and shows no card: the AI gets the reason and can try another way. "Don't push" holds until you lift it.
After 3 blocks in a row, or 20 in one turn, the card is back. An error, an unreadable answer or 30 s without one shows
the card. What always asks (above) still always asks, except creating or changing a file in the chat's current folder, by the file tools or by an isolated shell command: the reviewer
reads the diff and decides alone, without the judge; all files of one command go together. The card stays for files outside the folder (links followed), `.git`,
`.env` and key files, `AGENTS.md` / `CLAUDE.md`, diffs over 20,000 characters, a command that also deleted something or wrote files that are not text or links, and when the
folder is your whole home or in `~/.config`, `~/.local`, `~/.cache`, `~/.ssh` or `~/.gnupg`. Its effort (`low` unless you pick another) and `model:tag`
tags are set under it, apart from the chat's.

Each tool row says why the call ran: `Judge NN%` (the judge let it), `Reviewer` (the reviewer did; `Blocked` when it stopped it), `Allowed` (no permission needed: the allowed
list, a tool on Auto, a built-in), `Isolated` (ran in the isolation and wrote nothing) or `You` (approved on a card);
the reason is on the row's detail card and saved with the conversation.

Keys: an API key is optional (local servers need none). Save it from the AI page of irori Settings (Secret
Service, per base URL), or `secret-tool store --label="irori AI" service irori-ai url <base URL>`;
`~/.config/irori/ai-key` is read where there is no Secret Service.

Web search: Settings > Tools > *Web search* picks the service (`searchService`: `off` or `brave`) and saves its key
(Secret Service, `url https://api.search.brave.com`; `~/.config/irori/search-key-brave` without one). Without a key the
model gets no `web_search`. Brave's LLM Context returns the matching passages of each page (20 pages and about 30,000 chars per search; the model may ask for up to 50 pages, about 75,000 chars), so the
model opens fewer pages with `web_fetch`. To add a service: implement `SearchService` in gotoku's `web.rs`, give it an id in
`search_service`, and add a row to `searchServices` in `State.qml`.

Bottom island: the expand button above the panel moves the chat to irori's bottom island (half the screen, or all of it),
with past chats in a column on the left. The conversation and an unsent question move along; Esc closes it (a running turn goes on), and a screenshot hides it for the shot. It needs irori 0.41 or later (panel sizes on the widget grid, and the bottom island; older versions reject the plugin).

Bind a key in Hyprland: `qs ipc call plugins toggle ai/Chat`, or `qs ipc call sheet toggle ai/Stage` for the bottom island.

## Develop

```sh
nix develop                  # QML tools, Rust + node, qsdev, plugin-lint
nix run .#qsdev -- up        # VM with this checkout at ~/.config/irori/plugins/ai
qsdev enable ai              # first boot / fresh guest disk
qsdev reload                 # after editing QML (9p does not forward inotify)
plugin-lint                  # irori's plugin components check + qmllint syntax check
```

`dev-vm.nix` adds the `irori-agent` CLI to the guest's PATH (rebuilt by `qsdev up`).
Rust tests: `cd agent && cargo test && cargo clippy --all-targets` (keep both clean; [lints.clippy] in Cargo.toml).
The plugin's JS tests: `node ci/tags.test.js && node ci/fences.test.js`.

License: MIT.
