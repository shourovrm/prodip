# Prodip

Prodip (প্রদীপ, "oil lamp") is a terminal coding agent written in Rust. It
is one small binary that starts fast, uses little memory and sends the
model a short system prompt. It talks to models through OpenRouter by
default, and to other providers after `/login`.

[Download the latest release](https://github.com/shourovrm/prodip/releases/latest)

## Install

Linux and macOS:

```sh
curl -fsSL https://github.com/shourovrm/prodip/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/shourovrm/prodip/releases/latest/download/install.ps1 | iex
```

The script picks the binary for your system and puts it in `~/.local/bin`
(on Windows, `%LOCALAPPDATA%\Programs\prodip`, added to `PATH`). It checks
the release signature when `minisign` is installed. `prodip update`
replaces the binary later, and always checks the signature.

Set `OPENROUTER_API_KEY`, or run `/login` inside Prodip, then start it in
a project folder:

```sh
prodip                 # the terminal interface
prodip "fix the test"  # one request, answered on standard output
```

## Features

- **Tools:** read, write and edit files, run shell commands, read PDFs and
  documents, fetch pages, search the web, and make images and video.
- **Permissions:** the default auto mode runs commands without asking,
  except for dangerous ones such as `rm -r` outside the project,
  `git push --force` or `sudo`. Shift+Tab switches to asking first, to
  accepting edits, or to plan mode. A second model can review commands
  that no rule covers (`[permissions] reviewer`).
- **Sandbox:** shell commands run with the system read-only, only the
  project and `/tmp` writable, and folders such as `~/.ssh` hidden. Linux
  uses bubblewrap, macOS `sandbox-exec`. Windows has none, so use WSL2
  there for one. `sudo` asks for the password in a system dialog.
  `!command` runs a command of your own outside the sandbox.
- **Checkpoints:** a hidden git store saves the files before each turn
  changes them. `/undo` restores the last turn, `/rewind` any earlier one.
  Committing after each turn is optional (`[git] auto_commit`). In your
  home folder and in folders over 500 MB, only files changed with the edit
  tools are saved, so `/undo` misses what shell commands changed there, and
  auto-commit is off.
- **Subagents:** the agent can hand a task to a subagent. Its work shows
  as a block in the conversation; Ctrl+A opens the list. A subagent that
  edits works in its own git worktree, and you merge or discard its
  changes when the turn ends.
- **Sessions:** running Prodip sessions see each other. `/sessions` lists
  them; you can read their recent output, message them, answer their
  questions or stop them. On Windows, sessions cannot reach each other.
- **Long conversations:** the conversation is compacted into a summary
  when the prompt fills part of the context window (`[compact]`).
- **Plugins:** skills, slash commands, hooks and MCP servers attach as
  plugins; Claude Code skills work as they are.
- **Status bar:** provider, model, folder and branch, context used,
  subagents, sessions, permission mode and money spent.

`/help` lists the commands, `/shortcuts` the keys, and `/doctor` checks
the programs Prodip relies on.

## Configuration

Settings live in `~/.config/prodip/config.toml`; a project can add its own
in `.prodip/`. Sessions, checkpoints and logins live in
`~/.local/share/prodip`. The `XDG_CONFIG_HOME` and `XDG_DATA_HOME`
variables move them.

## Building

```sh
cargo build --release
```

Linux builds need `libseccomp` (`libseccomp-dev` on Debian and Ubuntu).
The design is recorded in [docs/decisions.md](docs/decisions.md).

## License

MIT
