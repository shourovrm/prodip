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
