# Architecture

Prodip is a terminal coding agent in Rust. A user types a request; the agent
sends it to a model on OpenRouter, runs the tools the model asks for, and
shows and saves every step. This document describes each part and the crate
it uses; `decisions.md` records why.

## Layout

The code is a Cargo workspace (one repository holding several Rust packages)
with two crates:

| Crate | Kind | Holds |
|---|---|---|
| `prodip-core` | library | agent loop, model client, built-in tools, permissions, sandbox, sessions, plugins |
| `prodip` | binary | command line, terminal interface, banner, `update` |

The terminal interface and the headless mode both use `prodip-core`; a
desktop window added later would be a third user.

| Path | Holds |
|---|---|
| `~/.config/prodip/config.toml` | models, OpenRouter options, permission mode and rules, limits |
| `~/.local/share/prodip/sessions/` | one JSONL file per session, plus generated files |
| `~/.local/share/prodip/plugins/` | the user's plugins and `plugins.lock` |
| `<repository>/.prodip/` | project rules and plugins, loaded after the user trusts the repository |

## Agent loop

The agent loop turns one user message into a finished answer. It sends the
conversation and the tool list to the model; if the reply has tool calls, it
checks permissions, runs them, appends the results and sends again. It stops
when the model replies with text only, when the user presses Esc, or at the
step limit from the config.

Example: the user types "summarise notes.md". The model calls
`read {"path":"notes.md"}`; `read` is read-only, so it runs at once; the
model then replies with the summary, and the loop ends after two model calls.

Crate: tokio. It streams the reply, runs tools and watches the keyboard at
the same time on one thread.

## Model client

The client sends a request to `https://openrouter.ai/api/v1/chat/completions`
with `stream: true` and yields text pieces and finished tool calls as they
arrive. The stream is server-sent events (SSE): lines such as `data: {...}`,
ending with `data: [DONE]`; the last chunk carries token counts and cost.
Our own parser of about 50 lines reads it.

The OpenRouter options come from Jonaki: the model list with prices, chosen
providers per model with fallbacks, routing and privacy settings, reasoning
effort, `cache_control` for `anthropic/` models, a background model and a
model per subagent type. A model service is plain config data (`base_url`,
`key_env`, wire format). The key comes from `OPENROUTER_API_KEY`.

Crates: reqwest (rustls, so no system OpenSSL), serde and serde_json.

## System prompt

The system prompt is built in a fixed order: who Prodip is, the tool list,
the user's instructions, one line per skill. The least-changing parts come
first, so prompt caching reuses them; the date goes at the front of each
user message, never into the system prompt. The target is under about 1,500
tokens including tool schemas. Before the first reply the banner shows an
estimate (characters divided by four, marked `~`); after it, the count
OpenRouter reports.

## Tools

Four tools are always present: `read`, `write`, `edit` and `bash`. `bash`
reaches git, Python, Node and every installed program. `read` on an image
sends the image to a model that accepts images.

Three media tools appear only when a model of their kind is set:
`generate_image`, `generate_vector_image` and `generate_video`, all through
OpenRouter. They save files to the session's folder and return path, size,
model and cost.

Output longer than the configured limit is cut, with a line saying how to
read the rest.

## Permissions

Every tool call passes one pure function (a function whose answer depends
only on its inputs) before it runs.

| Mode | Behaviour |
|---|---|
| `default` | read-only calls run; edits, commands and network calls ask |
| `acceptEdits` | file edits run; commands ask |
| `plan` | read-only; nothing changes |
| `bypass` | everything runs; for containers only |

Rules look like `Bash(git log *)`, `Edit(src/**)`, `Read(./.env)` and
`WebFetch(domain:docs.rs)`. They are checked deny, then ask, then allow; the
first match wins. They come from the global config, the project's
`.prodip/` and the user's private project file. After a session reads
outside content, a call that sends data out always asks; fetching and
searching only read, so they do not (D-029). A prompt offers
allow once, allow for this session, or deny.

## Sandbox

Commands run under bubblewrap (`bwrap`), started with
`std::process::Command`:

| Wall | bwrap arguments |
|---|---|
| system read-only | `--ro-bind / /` |
| project and `/tmp` writable | `--bind <project> <project>`, `--tmpfs /tmp` |
| secrets hidden | `--tmpfs ~/.ssh`, `--tmpfs ~/.aws`, `--tmpfs ~/.config/prodip` |
| no network | `--unshare-net` |
| no strays after Esc | `--die-with-parent`, own process group |
| no leaked keys | an emptied environment |

Later: a seccomp filter (libseccomp) and a network allowlist through a host
proxy; Landlock as an optional second layer.

## Sessions

Each session is a JSONL file; each message and step is one line, appended
when it happens, with `id` and `parentId` so a file can hold branches.
Search scans the files.

## Terminal interface

Prodip draws in the normal screen. Finished messages are printed once into
scrollback; only the bottom block (status line, input, permission prompt) is
redrawn, from the first changed line, inside synchronized-output sequences.
Esc stops the run, Shift+Tab cycles the permission mode, `/` starts a
command. The status line shows model, tokens and cost.

Images: Ctrl+V pastes a screenshot (through `wl-paste` or `xclip`); an image
path can be attached. Terminals with the kitty graphics protocol (kitty,
Ghostty, WezTerm) or iTerm2's protocol show images inline; others print the
path.

The start-up banner is in decision D-003.

Crates: crossterm; base64 and image (png, jpeg, webp) for images.

## Plugins

A plugin is a folder, usually a git repository, laid out like a Claude Code
plugin:

```
github/
  plugin.toml               optional: name, version, minimum Prodip version
  skills/pr-review/SKILL.md
  skills/pr-review/list-prs.sh
  commands/review.md
  hooks/hooks.toml
  mcp.toml
```

| Part | What it does | Protocol |
|---|---|---|
| Skill | know-how plus optional scripts | Agent Skills format; the prompt lists name and description, the model reads `SKILL.md` when needed and runs its scripts with `bash` |
| Command | a shortcut the user types | `commands/review.md` becomes `/review`; `$ARGS` is replaced with the rest of the line |
| Hook | allows or blocks an event | Claude Code's protocol: event JSON on stdin, exit 2 blocks with stderr as the reason, other non-zero exits warn |
| MCP server | a tool that keeps state between calls | started from `mcp.toml`, connected through rmcp |

Plugins cannot change the screen.

### Remote MCP servers

Prodip's MCP client speaks stdio only: it starts each server as a child
process and talks to it over stdin and stdout. A remote server, one reached
over HTTP, is added the way pi adds one: through a bridge command that runs
locally, speaks stdio to Prodip and HTTP to the server. `mcp-remote` is
such a bridge, and it also handles the server's OAuth login:

```toml
[mcp.example]
command = "npx"
args = ["-y", "mcp-remote", "https://example.com/mcp"]
```

This keeps HTTP transports and OAuth out of the binary; a server that
needs them costs one `npx` process instead.

## Updates

| What | Command | How |
|---|---|---|
| Install a plugin | `prodip plugin add <git-url>` | lists its skills, hooks and servers, asks, runs `git clone` |
| Update plugins | `prodip plugin update [name]` | `git pull`, records the commit in `plugins.lock` |
| Remove or disable | `prodip plugin remove\|disable <name>` | deletes the folder or marks it off |
| Update Prodip | `prodip update` | downloads the release, verifies its minisign signature, renames it over the old binary |

Nothing updates in the background.

## Crates

tokio, reqwest, serde, serde_json, toml, crossterm, base64, image, rmcp,
minisign-verify, libseccomp, landlock. Each is confirmed when the code that
needs it is written.

## Build stages

1. Core and headless mode: `prodip "question"` streams an answer with the four
   tools, OpenRouter and JSONL sessions.
2. Terminal interface: inline rendering, permission prompts, the banner,
   images in and out.
3. Sandbox: bubblewrap walls for `bash`.
4. Plugins: skills, commands, hooks.
5. OpenRouter options and media tools.
6. MCP servers and subagents.

Later: seccomp and the network proxy, a desktop window, other model
services, `prodip update`.
