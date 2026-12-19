# Architecture

Prodip is a terminal AI agent in Rust. A user types a request; the agent sends
it to a model on OpenRouter, runs the tools the model asks for, and shows and
saves every step. This document describes each part and the crate it uses.
The choices behind it are in `decisions.md`.

## Layout

The code is a Cargo workspace (one repository holding several Rust packages)
with two crates:

| Crate | Kind | Holds |
|---|---|---|
| `prodip-core` | library | agent loop, model client, built-in tools, approvals, storage, plugins |
| `prodip` | binary | command line, terminal interface, banner, `update` |

Both the terminal interface and the headless mode use `prodip-core`, and a
desktop window added later would be a third user of it.

Files on disk follow the XDG convention:

| Path | Holds |
|---|---|
| `~/.config/prodip/config.toml` | model, approval mode, limits |
| `~/.local/share/prodip/prodip.db` | every thread, message and step |
| `~/.local/share/prodip/plugins/` | the user's plugins and `plugins.lock` |
| `<repository>/.prodip/` | project plugins, loaded only after the user trusts the repository |

## Parts of the core

### Agent loop

The agent loop turns one user message into a finished answer. It sends the
conversation and the tool list to the model; if the reply contains tool calls,
it asks for approval where needed, runs them, appends their results and sends
again. It stops when the model replies with text only, when the user presses
Stop, or when a step limit from the config is reached.

Example: the user types "summarise notes.md". The model replies with a call
`read {"path":"notes.md"}`; the loop runs it without asking, because `read`
is read-only; the file text goes back; the model replies with the summary and
the loop ends after two model calls.

Crate: tokio, an async runtime. It lets one thread stream the model's reply,
run tools and listen for the Stop key at the same time.

### Model client

The model client sends one request to
`https://openrouter.ai/api/v1/chat/completions` with `stream: true` and
yields text pieces and finished tool calls as they arrive. OpenRouter streams
in server-sent events (SSE): lines such as `data: {...}`, ending with
`data: [DONE]`. Our own parser of about 50 lines reads them.

Crates: reqwest for HTTP, with rustls for TLS so that the binary needs no
system OpenSSL; serde and serde_json to turn JSON into Rust types and back.
A malformed tool call becomes a clear error that goes back to the model.

### System prompt

The system prompt is built in a fixed order: who Prodip is, the tool list,
the user's instructions, one line per skill. The parts that change least come
first, so that OpenRouter's prompt caching reuses them. The date and time go
at the front of each user message, never into the system prompt. The target
is under about 1,500 tokens for the prompt plus tool schemas. Before the first
reply the banner shows an estimate (characters divided by four, marked `~`);
after it, the exact count OpenRouter reports.

### Built-in tools

Four tools live in the core: `read`, `write`, `edit` and `bash`. On a PC,
`bash` reaches git, Python, Node and every installed program, so search and
code running need no tool of their own. A tool returns text; output longer
than the configured limit is cut, with a line saying how to read the rest.

### Approvals

Every tool has a risk level: read-only, changes files, or sends data out.
Read-only calls run at once. Other calls show the command and wait for allow
once, allow for this thread, or deny. `bash` always counts as a change,
because its effect cannot be known in advance. The rules follow Jonaki's
`ApprovalPolicy`, including the one that asks before sending data out after
the thread has read outside content such as a web page.

### Storage

Each message and each tool step is written to SQLite the moment it happens, so
a crash or Stop loses nothing. FTS5, SQLite's full-text index, makes old
threads searchable. The schema version lives in SQLite's `user_version`, and
Prodip applies missing upgrades on start.

Crate: rusqlite, built with SQLite bundled so that no system library is
needed.

### Config

One TOML file holds the model name, the approval mode and the limits. The
OpenRouter key is not in it; it comes from `OPENROUTER_API_KEY`.

Crate: toml, read through serde.

## Plugins

A plugin is a folder, usually a git repository:

```
github/
  plugin.toml          name, version, description, minimum Prodip version
  tools/gh-pr-list     any executable
  skills/pr-review.md
  commands/review.md
  hooks/before-tool
  mcp.toml             optional
```

Prodip finds each part by its folder name.

| Part | What it does | Protocol |
|---|---|---|
| Tool | an action the model can call | `tool --describe` prints JSON with `name`, `description`, `parameters` (JSON Schema), `risk` and `protocol: 1`. A call sends the arguments as JSON on stdin; stdout is the result; a non-zero exit is an error. The core enforces a time limit. |
| Skill | know-how the model reads when a task needs it | the prompt lists its name and first line; the model reads the file with `read` |
| Command | a shortcut the user types | `commands/review.md` becomes `/review`; `$ARGS` is replaced with the rest of the line |
| Hook | allows or blocks an event | events `session-start`, `before-message`, `before-tool`, `after-tool`, `after-run`; the event arrives as JSON on stdin; exit 0 continues, any other exit blocks with stderr as the reason |
| MCP server | a tool that keeps state between calls, such as a logged-in browser | started from `mcp.toml`, connected through rmcp, switched on per thread |

The `protocol` number lets a later Prodip change these rules and recognise old
plugins. Web search and fetching ship as official plugins rather than core
code.

Plugins cannot change the screen. A plugin that needs to would require code
inside the Prodip process, such as embedded Lua; that waits for a real case.

## Updates

| What | Command | How |
|---|---|---|
| Install a plugin | `prodip plugin add <git-url>` | lists the plugin's tools and hooks, asks, then runs `git clone` |
| Update plugins | `prodip plugin update [name]` | `git pull`, records the new commit in `plugins.lock`, shows what changed |
| Remove or disable | `prodip plugin remove\|disable <name>` | deletes the folder or marks it off |
| Update Prodip | `prodip update` | downloads the release for this platform, checks the SHA-256 checksum, writes it beside the binary and renames it over the old one |

A failed download leaves the installed binary untouched, because the rename
happens only after the check. Nothing updates in the background.

## Build stages

1. Core and headless mode: `prodip "question"` streams an answer using the
   four built-in tools, OpenRouter and SQLite.
2. Terminal interface: streaming chat, a step list, Stop, approval prompts,
   the banner.
3. Plugins: tools, skills, commands and hooks.
4. Threads and memory: per-thread history, a memory index, search of old
   threads.
5. Web: search, fetch and YouTube summaries as official plugins.
6. MCP servers and subagents.

Later: a desktop window, Landlock, scheduled tasks, more model services,
`prodip update`.
