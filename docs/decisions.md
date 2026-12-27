# Decisions

Each entry records one choice, the reason for it and what was rejected. New
entries go at the end with the next number. An entry is changed only by a
later entry that replaces it.

## D-001 · 2026-12-18 · Rust, one small binary

Prodip is written in Rust and ships as one binary. Most of an agent's time is
spent waiting for the model, so Rust does not make answers arrive sooner. It
does give a start-up well under a second, idle memory in the tens of
megabytes, and no runtime to install.
Rejected: Kotlin through Compose Multiplatform, which reuses Jonaki's code
but needs a Java runtime of about 200 MB.

## D-002 · 2026-12-18 · Name Prodip, a sibling of Jonaki

The name is Prodip (প্রদীপ, "oil lamp"). Prodip shares no code with Jonaki, the
Android app, and runs on a different device, so a separate name keeps the
repository, binary, config folder and issues apart. The README links the two
as siblings.
Rejected: "Jonaki Desktop", which suggests one app with synced threads.

## D-003 · 2026-12-19 · Start-up banner: haloed flame

The interactive terminal shows a six-row banner at start-up: a clay diya with
a centred flame inside a dim glow, and three status lines beside it. The
reference rendering is `docs/mockups/lamp.ans` (view it with
`cat docs/mockups/lamp.ans`).

| Part | Colour |
|---|---|
| Flame, tip to base | #fff3b0, #ffb703, #fb8500, #d9480f |
| Glow (`░`) | #c98a10 |
| Bowl | #b5652e |
| "prodip" | #ffb703 |
| Model name | #e0a06a |
| Version, path, labels | #8a8a8a |
| Token count | #a7d98a |

The banner is not printed in headless runs. The Bangla name stays out of the
banner, because many terminals do not join the conjunct প্র.

## D-004 · 2026-12-19 · Terminal interface first

The first front end is a terminal user interface (TUI). It is quicker to build
and test than a window, and it runs over SSH. The agent itself lives in a
library crate, so a desktop window (iced or Slint) can be added later on the
same core.

## D-005 · 2026-12-19 · OpenRouter as the only model service at first

Version 1 talks to one service, OpenRouter, through its OpenAI-compatible chat
completions API. One wire format reaches every model OpenRouter lists. The key
comes from the environment variable `OPENROUTER_API_KEY`.
Later, without a plugin: any other OpenAI-compatible URL (Ollama, DeepSeek) in
the config. Later, as new code: Gemini, the Anthropic Messages API, and
ChatGPT sign-in through the Responses API, as in Jonaki D-201.

## D-006 · 2026-12-19 · Approval prompts now, an OS sandbox later

Version 1 protects the user with approval prompts before any tool call that
changes files, runs a command or sends data out. A sandbox, where the kernel
itself refuses forbidden actions, comes in a later stage.
For that stage, Landlock is preferred: it is built into the Linux kernel,
needs no extra program and is set up in a few lines through the `landlock`
crate. The alternative is bubblewrap (`bwrap`, 87 KB, from Flatpak), which
Claude Code and Codex CLI use on Linux; it can also hide folders such as
`~/.ssh`, but every machine must have it installed.
Checked 2026-12-19: Claude Code's sandbox is off by default and uses
bubblewrap, socat and seccomp on Linux; Codex CLI's is on by default and uses
bubblewrap and seccomp; pi has no built-in sandbox and its docs recommend a
container.

## D-007 · 2026-12-19 · A small core on standard crates, no agent framework

The core does three things: talks to the model, runs a tool and saves each
step. The planned crates are tokio, reqwest with rustls, serde, serde_json,
toml, rusqlite with FTS5, ratatui and crossterm; rmcp, landlock and sha2 join
in later stages. The model client and the server-sent-events parser are our
own code, a few hundred lines. Each dependency is still confirmed with the
user when the code that needs it is written. `docs/architecture.md`
describes each part.
Rejected: rig, langchain-rust and genai, because each builds prompts and tool
calls its own way, and that hidden text is what Prodip avoids. Also rejected:
clap, because the command line has four forms that the standard library
parses.

## D-008 · 2026-12-19 · Plugins are folders of files and programs

A plugin is a folder, usually a git repository, holding any of five parts:
tools (programs the model calls), skills (markdown), commands (prompt
templates you type as `/name`), hooks (programs run on events) and MCP
servers (long-running tool servers). Nothing runs inside the Prodip process,
so a broken plugin cannot crash it, and each part updates on its own.
`docs/architecture.md` gives the protocol.
Rejected: shared-library plugins (`.so`), which break between compiler
versions; WebAssembly plugins, whose runtime adds megabytes; TypeScript-style
in-process extensions as in pi, which need a large extension interface in the
core. Embedded Lua (mlua) stays possible later if a plugin must change the
screen.

## D-009 · 2026-12-19 · Updates: git for plugins, one-file swap for the core

`prodip plugin add|update|remove` runs the `git` command, and a lock file
records each plugin's commit. `prodip update` downloads the newest GitHub
release, checks its SHA-256 checksum, writes the new binary beside the old
one and renames it over the old one. Prodip never updates or checks for
updates in the background. The database upgrades its own schema on start.

## D-010 · 2026-12-19 · Sessions as append-only JSONL files

Replaces the SQLite storage in D-007. Each session is one JSONL file (one JSON
object per line) under `~/.local/share/prodip/sessions/`, and each message and
tool step is appended the moment it happens. Every line has an `id` and a
`parentId`, as in pi's session format, so one file can hold branches. A crash
loses at most the line being written, and the file is readable with `cat`.
Search of old sessions scans the files; an index is added only if that gets
slow. Claude Code, pi and Codex CLI store sessions the same way.
Rejected: rusqlite (a crate and a schema for no gain on a PC), sqlx (async
and macro weight), turso (not yet 1.0), redb (no search).

## D-011 · 2026-12-19 · Inline terminal interface on crossterm

Replaces ratatui in D-007. Prodip draws in the terminal's normal screen, not
the alternate screen, so the terminal's own scrollback, search and selection
keep working. Finished messages are printed once; only a bottom block
(status line, input, permission prompt) is redrawn, from the first changed
line, inside synchronized-output sequences to avoid flicker. pi, Claude Code
and Codex CLI all keep history in normal scrollback. crossterm handles raw
keys and colours; the renderer is our own code.
Keys follow Claude Code: Esc stops the run, Shift+Tab cycles the permission
mode, `/` starts a command; the status line shows model, tokens and the
cost OpenRouter reports. The exact bindings are checked against Claude Code
when built.
Rejected: ratatui, a widget toolkit larger than a chat log needs; Codex CLI
uses it with a large custom layer on top.

## D-012 · 2026-12-19 · Claude Code-style permissions, bubblewrap sandbox

Replaces the Landlock preference in D-006; the user chose bubblewrap and
Claude Code's permission style.
Permissions: modes `default` (ask before changes), `acceptEdits` (edits
run, commands ask), `plan` (read-only) and `bypass` (containers only).
Rules look like `Bash(git log *)`, `Edit(src/**)`, `Read(./.env)`,
`WebFetch(domain:docs.rs)`; they are checked deny, then ask, then allow, and
the first match wins, so an allow rule never overrides a deny. Rules come
from three layers: global, project and the user's private project file.
Jonaki's extra rule is kept: after a thread reads outside content, any call
that sends data out asks.
Sandbox: commands run under `bwrap`, started with `std::process::Command`
and the walls passed as arguments: the system read-only, only the project
and `/tmp` writable, `~/.ssh`, `~/.aws` and Prodip's config hidden, and
`--unshare-net` for no network. Codex CLI does the same and keeps Landlock
only as a legacy option. A seccomp filter and a network allowlist through a
host proxy, as in Claude Code's sandbox-runtime, follow in a later stage.

## D-013 · 2026-12-19 · Plugins follow Agent Skills, MCP and Claude Code hooks

Replaces the tool protocol in D-008. A plugin folder holds `skills/`,
`commands/`, `hooks/` and an MCP config, with an optional manifest, as in
Claude Code's plugin layout.
- Skills use the Agent Skills format (agentskills.io): a folder with
  `SKILL.md` and optional scripts. A small ability is a skill plus a script
  the agent runs through `bash`, so it puts no tool schema in the prompt.
  Skills written for Claude Code work unchanged.
- A tool that keeps state between calls is an MCP server, connected through
  rmcp; any existing MCP server works.
- Hooks follow Claude Code: the event as JSON on stdin, exit 2 blocks with
  stderr as the reason, other non-zero exits only warn.
Rejected: our own `--describe` tool protocol, a third way in that no other
tool speaks.

## D-014 · 2026-12-19 · Signed releases

Amends D-009. Each release carries a minisign signature, and `prodip update`
verifies it with minisign-verify before the rename. A checksum served from
the same place as the binary does not prove who built it; a signature does.
Rejected: the self_update crate, more code than the swap needs.

## D-015 · 2026-12-19 · OpenRouter settings, taken from Jonaki

Amends D-005. Only OpenRouter is built for now; other services wait. The
config keeps Jonaki's OpenRouter options:
- the model list from `GET /api/v1/models`, with prices (Jonaki D-105);
- per model, chosen providers from `GET /api/v1/models/{id}/endpoints`, sent
  as `provider.order` with `allow_fallbacks` (Jonaki D-159);
- a routing choice and privacy settings (`data_collection`, `zdr`);
- reasoning effort per model;
- `cache_control: {type: "ephemeral"}` for models whose id starts with
  `anthropic/` (Jonaki D-175);
- a background model for titles and summaries, and a model per subagent
  type (Jonaki D-195, D-065).
A model service is plain config data (`base_url`, `key_env`, wire format),
as in Codex CLI, so a second service is a new entry, not a new trait.

## D-016 · 2026-12-19 · Image, vector and video generation through OpenRouter

As in Jonaki D-160, D-169 and D-170: `generate_image` (`POST
/api/v1/images`), `generate_vector_image` (models whose output format is
exactly `["svg"]`) and `generate_video` (`POST /api/v1/videos`, polled,
pending jobs saved so a stopped run can collect them). Files go to the
session's folder and the tool returns the path, size, model and cost. Each
call asks, because it spends money. A tool appears in the prompt only when a
model of its kind is set, so the prompt stays short for users who do not
use them.

## D-017 · 2026-12-19 · Images in and out of the terminal

In: Ctrl+V pastes a screenshot from the clipboard (through `wl-paste` or
`xclip`), a dropped or typed image path is attached, and `read` on an image
sends it to a model that accepts images. Large images are scaled down first,
because image tokens cost money.
Out: in terminals with the kitty graphics protocol (kitty, Ghostty, WezTerm)
or iTerm2's protocol, images such as generated pictures and screenshots are
shown inline. Other terminals get the file path.

## D-018 · 2026-12-19 · Crate list

Replaces the list in D-007. Each crate is still confirmed with the user when
the code that needs it is written.

| Crate | For |
|---|---|
| tokio (only needed features) | async runtime |
| reqwest (rustls) | HTTP and streaming |
| serde, serde_json | JSON |
| toml | config |
| crossterm | terminal keys and colours |
| base64 | images to the model and to the terminal |
| image (png, jpeg, webp only) | scaling and converting images |
| rmcp | MCP servers |
| minisign-verify | release signatures |
| libseccomp | seccomp filter in the sandbox |
| landlock | optional second sandbox layer |

libseccomp links the system's C library; seccompiler (pure Rust, last
release 2025-03) is the fallback if that is a problem.

## D-019 · 2026-12-19 · Codex CLI as a reference for Rust problems

Codex CLI is written in Rust. When a problem comes from the choice of Rust
(a crate that is missing or immature, the sandbox, terminal handling,
streaming, packaging), Codex's solution is one place to look. It is not the
design reference: Prodip's design follows its own decisions. Codex is
Apache-2.0, so code adapted from it keeps its notice.

## D-020 · 2026-12-19 · Chosen Claude skills and web search

Skills in `~/.claude/skills` load only when named in `claude_skills` in the
config; the user's list is simplify, writing, impeccable and youtube-watch.
Prodip's own skills (`~/.config/prodip/skills`), plugin skills and project
skills always load, and a Prodip skill wins over a Claude skill of the same
name: Prodip has its own shorter new-project. Why: loading all 26 Claude
skills made the system prompt about 2,900 tokens; each skill's description
is sent with every request.

`web_search` follows Jonaki's D-011: Tavily, Serper, Ollama and Exa, tried in
the order `[search] services` gives. A service whose key variable
(`TAVILY_API_KEY`, `SERPER_API_KEY`, `OLLAMA_API_KEY`, `EXA_API_KEY`) is
unset is skipped, and the tool is absent when none is set. A service out of
credit or rate-limited hands over to the next; any other failure ends the
search. The tool description asks for general topic words only, as Jonaki's
amendment does. It replaces the build-with-exa skill.

## D-021 · 2026-12-19 · Claude Code habits: compaction, queue, rules, status, /config

- Compaction: `/compact [focus]`, and by itself once a prompt fills
  `compact.at_percent` (default 50) of the model's context window, the
  smallest among its `OpenRouter` providers. The background model writes the
  summary; the session file gets a `compaction` entry and a resumed session
  starts from it.
- Enter during a run queues the message; queued messages go out together when
  the run ends. Ctrl+Enter stops the run and sends at once.
- A permission question offers "Yes, and don't ask again" with a rule such as
  `Bash(git log *)`, saved to `.prodip/config.local.toml`; for edits it allows
  all edits in the project for the session. `propose_skill` never offers it.
- The status line shows the items in `[statusline] show`: model, mode,
  context share, session cost, and from `OpenRouter`'s `/credits` and `/key`
  the balance, today's and this month's spend, and the key's remaining limit.
  It is read in the background at start and after each run.
- `/config` lists settings (auto-compact, threshold, sandbox network, status
  items) and saves a change to the user config at once; the file is rewritten,
  so its comments are lost.
- New tools: `web_fetch` (a small HTML-to-text stripper of our own instead of
  a Readability crate; PDFs through `pdftotext`), `read_document` (`pdftotext`
  and `pandoc`, run inside the sandbox), `propose_skill` (saved only after
  the user reads and approves it).
- The system prompt says to reply in the user's language: Qwen answered an
  English question in Chinese without it.
- Line wrapping counts wide characters as two columns with a small table of
  our own; counting characters broke the redraw on Chinese text.

## D-022 · 2026-12-19 · Full window, pickers, questions, memory, sessions

- The interactive interface is a full window by default, as in Claude Code
  and pi: the alternate screen, a cell grid drawn row by row (only changed
  rows are written, inside a synchronized update), mouse reporting on. From
  the bottom up: a three-line footer (folder and title; context share and
  model; activity and money), the input box between two rules, then any open
  window, permission question, suggestions and queued messages, and the
  conversation filling the rest. The inline interface it replaces repeated
  streamed lines once an answer grew taller than the screen.
- The conversation is a list of items (prompt, answer, thinking, tool call
  with its result or diff, notice, picture), each rendered for the width and
  kept until it changes. Prompts sit on a tinted band; answers are Markdown
  rendered in the core (`markdown.rs`); thinking is one dim line until
  Ctrl+T; `edit` and `write` return a diff shown under the call. Wheel,
  Page Up/Down and Ctrl+Home/End scroll; dragging selects and letting go
  copies through `wl-copy` or `xclip`. Pictures use kitty's placements by id,
  so they move with scrolling; other terminals show no pictures.
- Suggestions while typing: commands after a leading `/`, the project's files
  and folders after `@` (from `git ls-files`, or a walk without hidden
  folders and build output). Tab takes one.
- One list type with search serves `/model` (the scoped models, or all when
  none are pinned), `/scoped-models` (Space marks, Enter saves
  `scoped_models`; Ctrl+P cycles them), `/resume` (this folder's sessions
  with title, age and message count) and `/memory`. The model list comes from
  `OpenRouter` and is cached for a day.
- `ask_user`: the model asks one or more questions with options; the window
  shows them one at a time with a row for an answer of one's own. A headless
  run answers none.
- Instructions at three levels: `~/.config/prodip/AGENTS.md`, the project's
  `AGENTS.md`, and the personal `AGENTS.local.md`. Memory per project lives
  in the data folder; only its index, capped at 2,000 characters, is in the
  prompt, and the model reads a note when it needs it. `#note` adds one.
  `/memory` opens a file in `$VISUAL`/`$EDITOR` in a new terminal window.
- Sessions get a title from the background model (default
  `qwen/qwen4-35b-a3b`, chosen in `/config`) after the first answer; the
  title shows in the footer and the terminal's title. New commands: `/copy`,
  `/cost`, `/context`, `/permissions` (with the built-in read-only commands
  that need no question), `/init`, `/doctor`, `/clear`, `/export`, `/skills`,
  `/mcp`, `/title`, `/fork`, `/shortcuts`.
- The terminal is restored with what was learnt at start: asking again whether
  kitty's key reporting is on made quitting wait about two seconds for a
  reply the key reader had taken.
- Remote MCP servers run through a stdio bridge (`mcp-remote`); see
  architecture.md. No HTTP transport of our own.

## D-023 · 2026-12-20 · Syntax highlighting with rules of our own

- Code blocks in answers and the lines of a diff are coloured by language
  with `highlight.rs` in the core: a table describes 31 languages (keywords,
  built-in types, comment marks, quotes, multi-line strings) and one scanner
  reads code a line at a time, carrying an open block comment or string to the
  next line. Markup (HTML, XML) and Markdown have their own small scanners.
  Diffs colour the old and the new file apart.
- `syntect` was measured and not taken: +2.2 MB on an 8.3 MB binary, 10 new
  crates, +25 s on a clean release build, and no TOML, TypeScript, Kotlin,
  Swift or Dockerfile in its built-in set. The rules here add no crate.
- Known gaps, accepted: code inside strings (f-strings, template literals)
  stays string-coloured; a language inside another (a script in HTML) is not
  coloured; a diff that starts inside a comment cannot know it.
- A language note goes before each user message with the date: "Answer in
  the language the user asked for, else in the language of this message."
  Qwen drifted into Chinese after tool calls in 2 of 2 runs without it and
  0 of 2 with it; "always answer in Bangla" still held.

## D-024 · 2026-12-20 · Logins and providers beyond OpenRouter

Changes D-002's "OpenRouter only for now".

- `/login` lists 25 providers (`providers.rs`; AnonRouter added 2026-12-21). OpenRouter and OpenAI sign in
  in the browser; the rest take a pasted API key, shown as dots. Logins are
  saved in `<data_dir>/credentials.json`, mode 0600. A saved login wins over
  the provider's environment variable. `/logout` forgets one. There is no
  `/provider` (removed 2026-12-21): `/model` lists the models of every
  provider with a login or a key, so picking a model picks its provider.
- Browser sign-in is OAuth with PKCE and a one-shot server on 127.0.0.1;
  Esc cancels the wait. OpenRouter hands back a normal API key. OpenAI uses
  "Sign in with ChatGPT" for third-party agents: the public client id
  `dynamic_agent_client`, the agent name "Prodip" and a random id for this
  installation; its tokens last about an hour and are renewed on use.
  Codex CLI's own client id and the Claude Pro/Max sign-in, which pretends
  to be Claude Code, were left out on purpose.
- OpenAI's sign-in tokens reach only the Responses API, so `responses.rs`
  speaks it (Meta uses it too); every other provider uses chat completions.
  OpenRouter's routing, reasoning and cache options go to OpenRouter only.
- The switch lasts for the session, as `/model` does; `provider` in
  config.toml sets the one a session starts with. On other providers the
  footer shows no balance, `/cost` shows tokens without prices (they send
  none), automatic compaction needs `compact.context_window`, and titles and
  summaries use the conversation's model. Scoped models, the background
  model and the media tools stay OpenRouter's; the media tools need an
  OpenRouter key whichever provider is in use. Subagents keep the client
  they started with.
- `aws-lc-rs` is now named in prodip-core for SHA-256 and random bytes. It
  was already compiled in as rustls's crypto, so the binary gains no crate.
- Not yet tried with a real account: the OpenAI sign-in (it needs the
  user's browser) and the API-key providers, whose addresses come from
  their documentation. The Responses client was tried through OpenRouter's
  copy of that API, with a tool call and its result.

## D-025 · 2026-12-20 · Auto mode, checkpoints, subagent worktrees, peers

- Auto is the new default permission mode: every call runs except the
  dangerous ones (`dangerous.rs`) and those an ask rule names; deny rules
  still deny. Dangerous means `rm -r` of the project itself or anything
  outside it, `git push --force` (`-f`, `--force-with-lease`, `+branch`),
  `git reset --hard`, `dd`, `mkfs*`, writes into `/etc`, a download and a
  shell in one command, and `sudo`, `doas`, `pkexec`. Every chained or
  nested command is checked. Dangerous calls ask in every mode but bypass,
  whatever the allow rules say, so they offer no "don't ask again".
  Shift+Tab: Auto → Default → AcceptEdits → Plan → Auto.
- `permissions.reviewer` (off by default) asks a model about auto-mode
  commands no rule classifies. Jev models go through OpenRouter's
  decisions API with one yes/no question (safe when the probability is at
  least 0.65, the use-jev skill's "sure" line); others get a one-word chat
  prompt. Risky, an error or 5 s without an answer all ask the user.
- Commands with `sudo` run outside bubblewrap, whose `no_new_privs` stops
  sudo, with a desktop password dialog: a shell function turns `sudo` into
  `sudo -A` with `SUDO_ASKPASS` (ksshaskpass, ssh-askpass, a zenity
  wrapper), or into `pkexec`; macOS uses `osascript`, Windows
  `Start-Process -Verb RunAs`. The macOS and Windows paths are not tried.
- On OpenRouter the upstream provider of a model's first answer is asked
  for first afterwards (`order`, `allow_fallbacks = true`, the routing
  settings kept), so the prompt cache is hit. Chosen providers win.
- Automatic compaction in the middle of a turn repeats the turn's request
  after the summary with a note to go on; the turn's tool calls live only
  in the summary.
- Checkpoints: a hidden git store per project under
  `<data_dir>/checkpoints/`, used through `GIT_DIR`/`GIT_WORK_TREE`, taken
  before the first edit or command of a turn; `.gitignore` files apply by
  themselves. Kept 30 days. `git.auto_commit` (off) commits the files a
  turn changed with a message from the background model.
- Subagents get an id; all their events reach the screen wrapped. Types
  other than `explore` work in a git worktree on `agent/<type>-<id>` when
  the project is a repository; merging applies their patch to the project
  as uncommitted edits.
- Sessions on Unix listen on `$XDG_RUNTIME_DIR/prodip/<pid>.sock` for
  status, tail, message, answer and stop requests, one JSON line each.
  Messages from other sessions enter the conversation marked as not from
  the user, and count as outside content.

## D-026 · 2026-12-20 · Status bar, blocks, dashboards, install

- The footer is one status bar in two halves (changed 2026-12-21 from one
  line split by pipes, which ran past 120 columns). Left: the model without
  its vendor prefix and its effort, the provider (with `→ upstream` once
  routing sticks), the folder and git branch (read from `.git/HEAD`, no
  process). Right edge: a context spark coloured against the compaction
  threshold, the mode, and the money. The right half is laid out first, so
  a narrow window cuts the left with "…". Money is the balance where the
  service reports one, else what the session spent; today, month and key
  limit show only when `[statusline] show` asks. Subagents and other
  sessions are left to the dashboard.
- Tool output past three lines and diffs past twelve are cut to a preview;
  a click on the block, or Ctrl+O for the latest, opens all of it in a
  window above the input.
- Subagents show as a block in the conversation that follows their steps.
  `/agents` or Ctrl+A opens a list over the conversation; Enter widens it
  to the whole window with the chosen subagent's live transcript beside the
  list. Changes a subagent left in a worktree open in a window when the run
  ends: `m` merges, `d` discards, Esc keeps the branch. Paths into the
  project in a subagent's task are rewritten to its worktree.
- `/sessions` lists the other Prodip sessions the same way; the wide view
  shows the chosen one's last transcript lines. `y`/`n` answer its
  permission question, `x` stops its run, and text typed and sent goes to
  it as a message. While another session waits for an answer, a strip above
  the input says so; Ctrl+G opens it. A message that arrives while idle
  starts a turn.
- `/undo` restores the latest checkpoint, `/rewind` a chosen one.
- Releases: one binary per system on GitHub (Linux x86_64 and arm64, a
  macOS universal binary, Windows x86_64), each signed with minisign.
  `install.sh` (`curl … | sh`) and `install.ps1` (`irm … | iex`) pick the
  system's binary; `prodip update` checks the signature every time.
- On macOS commands run under `sandbox-exec` with a profile that matches
  the Linux walls: writes only in the project, `/tmp` and the writable
  folders, hidden folders unreadable, no new Unix sockets but the name
  lookup one. Windows has no sandbox, so `sandbox.enabled` is off there
  by default and on is an error that points to WSL2; sessions there cannot
  reach each other, since tokio has no Unix sockets on Windows. Config
  and data fall back to `~/.config/prodip` and `~/.local/share/prodip`
  on every system. Neither path has been compiled or run yet.
- Automatic compaction turns itself off for the session, with a notice,
  when the first prompt after a compaction already fills the threshold:
  compacting again would only summarise the summary, in a loop.

## D-027 · 2026-12-21 · Scoped models across providers

- Scoped models may come from any provider with a login or a key, not
  only OpenRouter (this replaces that part of D-024). Another provider's
  model is saved as `provider:model`, such as `openai:gpt-6-luna`; a bare
  id stays OpenRouter's, so existing lists keep working. OpenRouter ids
  put a `/` before any `:`, so the two never collide.
- Every model row starts with its provider, so `openrouter
  openai/gpt-6-luna` and `openai  gpt-6-luna` read apart. Choosing a
  model from `/model` or Ctrl+P switches to its provider first.
- In `/scoped-models`, Space or Enter marks a row and Ctrl+S saves; the
  list stays open and its footer says whether the marks are saved. Esc
  closes it.

## D-028 · 2026-12-21 · Bands tinted from the terminal's background

- Prodip draws no fixed dark backgrounds. At start it asks the terminal
  for its background (OSC 11, as Codex does) and draws each band a few
  percent away from it: toward black in a light theme, toward white in a
  dark one; diff lines lean toward red or green. Text keeps the
  terminal's own colour, and the selected row keeps its accent `›`.
- A terminal that does not answer within 250 ms gets no bands; the
  pointer alone marks the row.
- A theme switch sends no event crossterm passes on, so after 2 seconds
  without input Prodip asks again and redraws when the background changed.
  It stops asking if the terminal stops answering.

## D-029 · 2026-12-21 · Reading the web after outside content

- The rule that every network call asks once the conversation holds
  outside content now leaves out `WebFetch` and `WebSearch`. They follow
  the mode and the rules as before: auto mode runs them, and "don't ask
  again" for a site works. Asking at every site made searching unusable.
- Calls that send data out (uploads from the shell, `SendMessage`) still
  ask. A fetched address could still carry data in its query; that risk is
  accepted for reading.

## D-030 · 2026-12-21 · AnonRouter's providers, prices and balance

Changes D-024's "no prices, no balance" for AnonRouter alone, as asked
for after Jonaki D-211. `anonrouter.rs` holds it.
- Providers: `[models."<id>"] providers` and `allow_fallbacks` work as
  on OpenRouter. They go out as `provider.order`; without fallbacks also
  as `provider.only`, because AnonRouter answers from another provider
  when told `allow_fallbacks: false`. Without a choice, the provider of
  the model's first answer is asked first, as on OpenRouter (D-025), and
  the footer shows it. `reasoning_effort` goes out as that field.
- Prices: the public catalog (`control.anonrouter.ai/v1/catalog/models`,
  about 2 MB, no key sent) is cached for a day. It gives `/model` names,
  prices (the cheapest usable provider's) and context windows (the
  smallest), so automatic compaction works without
  `compact.context_window`. Usage carries no cost, so each answer is
  priced at the provider the `x-anonrouter-selected-model` header names;
  one model's prices differ more than threefold between providers. When
  the catalog has no price, the answer still counts its tokens and a
  notice says the cost is missing.
- Balance: `GET control.anonrouter.ai/v1/balance` needs a management key
  (`arm_…`). It is optional: `/login` → AnonRouter saves a key starting
  `arm_` beside the chat key (`ar_…`) without switching provider, and
  `ANONROUTER_MANAGEMENT_KEY` works too; logging out drops both; the footer shows
  `available_usd` as the balance. Today, month and key limit stay empty:
  AnonRouter has no endpoint for them. Not tried yet: no management key.
- Tried with the real catalog and a fake key only; pricing an answer is
  covered by tests, not by a real request.
- `/providers` first asks which model: the current one and the scoped
  models of `/model` that run on OpenRouter or AnonRouter (with one, it
  skips the question). It then lists that model's providers (OpenRouter's
  endpoints list, AnonRouter's catalog), cheapest first, with prices,
  context window and a "no tools" warning. Space or Enter marks, Ctrl+S
  saves the marks as that model's default providers and uses them from the
  next request; marked ones are tried from the top. Settings are named
  like scoped models: `[models."<id>"]` on OpenRouter,
  `[models."anonrouter:<id>"]` on AnonRouter, because the two name the
  same model's providers differently. `allow_fallbacks` stays a config
  setting.

## D-031 · 2026-12-26 · Claude plan sign-in through the OAuth flow pi uses

Changes D-024's leaving out of the Claude Pro/Max sign-in, as asked for
after Jonaki D-202. The API-key `anthropic` provider stays as it is.
- A separate provider `claude` ("Claude (Claude plan sign-in)") signs in in
  the browser and saves tokens in `credentials.json` under `claude`;
  `ANTHROPIC_OAUTH_TOKEN` works when no login is saved. The flow follows pi
  and Jonaki: Claude Code's public client id
  `9d1c250a-e61b-44d9-88ed-5944d1962f5e`, PKCE S256 with the verifier as
  state, `claude.ai/oauth/authorize` with `code=true`, the scopes
  `org:create_api_key user:profile user:inference user:sessions:claude_code
  user:mcp_servers user:file_upload`, and `http://localhost:53692/callback`
  (any free loopback port if that one is taken). Token exchange and refresh
  at `platform.claude.com/v1/oauth/token` are JSON requests. Claude replaces
  the refresh token each renewal, so the client saves every renewal.
- Requests use Anthropic's Messages API (`POST /v1/messages`, `messages.rs`)
  because the plan tokens do not reach the OpenAI-compatible endpoint. They
  send `anthropic-version`, `anthropic-beta:
  claude-code-20250219,oauth-2025-04-20`, `user-agent: claude-cli/2.1.322`,
  `x-app: cli`, and the Claude Code identity as the first system block, as
  pi and Jonaki send. Tools take Claude Code's casing when the name matches
  (`read` becomes `Read`; `web_fetch` stays `web_fetch`); tool ids are
  normalized, results share a user turn, and the last user block and tools
  carry ephemeral cache control. `max_tokens` follows pi's catalog of the
  Claude models (128,000 for most, 64,000 for 4.5, 32,000 for Opus 4.1,
  8,192 otherwise). A stream without `message_stop`, a refusal, or a
  `max_tokens` stop is an error.
- `/model` asks `GET /v1/models?limit=1000` with the oauth beta header and
  reads `display_name`; the list is cached like other providers'. Anthropic's
  list carries no context window, so automatic compaction still needs
  `compact.context_window`.
Risk: as Jonaki D-202 records, Anthropic's Consumer Terms forbid third-party
apps on a Claude subscription and Anthropic may block these tokens; the user
chose to proceed. Not yet tried with a real account (there is no Claude
login in this environment); tests use local servers.

## D-032 · 2026-12-26 · Editing keys in the input box

- The keys are those of Claude Code and the shell. Ctrl+W and
  Alt+Backspace delete the word before the cursor, Alt+D the word after
  it, Ctrl+U and Ctrl+K the line up to the cursor and after it. Ctrl+Y puts
  back the last text one of these deleted. Ctrl+Left and Alt+B, Ctrl+Right
  and Alt+F move by a word. A word ends at white space.
- Up and Down move between the lines of a message. They reach the message
  history only from its first and last line.
- Ctrl+A stays the subagents dashboard, so Home is the only key for the
  start of the line.
- Context windows come from each provider's model list, not only from
  OpenRouter and AnonRouter. Anthropic's list has them as
  `max_input_tokens`, which corrects D-031. `compact.context_window` is
  needed only for a provider whose list has none.

## D-033 · 2026-12-27 · No checkpoints in the home folder

- Prodip takes no checkpoints when the project folder is the home folder or
  one above it; a notice at the start says so. This also turns off
  `git.auto_commit` there, which needs a checkpoint to know what changed.
  A checkpoint copies every file git does not ignore. In a real home folder
  that took more than two minutes and 8.6 GB, then failed because a file
  disappeared meanwhile.
- A tool call is shown before its checkpoint is taken, so the wait in a
  large project has a visible cause.

## D-034 · 2026-12-27 · `!` runs the user's own command outside the sandbox

- A message that starts with `!` runs in bash, in the project folder, with
  the user's environment, no sandbox and no permission check. The sandbox
  guards against what the model decides to run; here the user typed the
  command. The model cannot use `!`.
- The command and its output join the conversation without a model call, so
  the next message can refer to them, as in Claude Code.
- It ends when bash ends. Programs it left in the background live on, which
  is how `!~/.config/polybar/launch.sh` restarts a panel. There is no time
  limit; Esc stops the command.
- Among queued messages a `!` command goes alone, so no other text reaches
  the shell.

## D-035 · 2026-12-27 · Edit history where a snapshot is too large

Replaces the first point of D-033.
- In the home folder, and in a project whose files git does not ignore add
  up to more than 500 MB, Prodip copies each file just before an edit tool
  changes it, as Claude Code does. `/undo` and `/rewind` then restore those
  files only; what shell commands changed stays, and a notice says so.
  `git.auto_commit` is off there.
- Every other folder keeps whole snapshots. In 97 saved sessions the edit
  tools changed files 18 times and shell commands at least 8 times, and an
  undo without the shell's changes would restore part of a turn.
- The folder is measured before the first change of a session, not at the
  start, so starting stays fast.

## D-036 · 2026-12-27 · The background question waits on one thread

Replaces the 250 ms limit in D-028 and adds a crate to the list in D-018.
- The answer is read with `poll()` and a time limit on the thread that asks.
  Before, a second thread read it and stayed after the limit. It then took
  bytes from the key reader, and mouse and key codes filled the input box.
- The limit is 2 seconds. An answer after the limit is typed into the input
  box as text; with 250 ms, one that took 0.6 seconds did that. A terminal
  that never answers delays the start by up to 2 seconds, and keys pressed
  during its one unanswered later check are lost.
- rustix (only on Unix, feature `event`) gives `poll()`, which the standard
  library lacks. crossterm already brings it in, so it adds no package.

## D-037 · 2026-12-27 · Tool output expands in place

Replaces the window for tool output in D-026.
- A click on a cut tool call shows its whole command and output where it
  stands in the conversation, and a second click cuts it again, as in Claude
  Code. A call with nothing hidden does not react.
- Ctrl+O does the same for every tool call, and for later ones until it is
  pressed again.
- The window above the input opened on any click on a tool call, even one
  meant to focus the terminal, and stayed there while the conversation went
  on. Reports such as `/help` and `/cost` keep it.
- The preview counts wrapped rows, so one very long line is cut too.

## D-038 · 2026-12-27 · New sessions start with the last model chosen

Replaces "the switch lasts for the session" in D-024.
- `/model` and Ctrl+P save the model and its provider as `model` and
  `provider` in the user's config.toml, so the next session, in any folder,
  starts with them. A trusted project's own config still wins. Sessions
  already open keep their model.
- Resumed sessions start with the saved model too, as before.
- Subagents without a model in `subagent_models` use the model the session
  started with, so they follow the saved model from the next session on.
- Logging out of the provider in use, when no key is left for it, sets the
  default model again, because Prodip does not start without a key.

## D-039 · 2026-12-27 · Marked models come first

- In `/scoped-models` the saved marks are at the top of the list, as in pi,
  so they need no search among hundreds of models. Ctrl+S moves newly marked
  rows up and unmarked ones back to their places; marking alone moves
  nothing. `/providers` uses the same list and does the same.
