# Prodip

Prodip (প্রদীপ, "oil lamp") is a lean terminal coding agent written in Rust. It
is the desktop sibling of Jonaki, the Android agent app in `~/repos/jonaki`.

## Status
Version 0.1 under construction. The design is settled in `docs/`; a change
to it starts as a new decision in `docs/decisions.md`.

## Goals
- Lean on the OS: one small binary, fast start, low memory.
- Lean system prompt, so the model works freely.
- Easy to mod: skills, commands, hooks and MCP servers attach as plugins.

## Stack
Rust 2024, a Cargo workspace; profile copied from `~/.claude/stacks/rust`
(`justfile`, `profile.just`, `clippy.toml`, `rustfmt.toml`; do not edit).
Crates are listed in decision D-018; a new one is asked for.

## Commands (always use these, not raw tools)
- `just check`              format, clippy, tests; once before commit
- `just slice-check <crate>` lint and test one crate
- `just build`              release build
- `just dev [args]`         run prodip

## Layout
crates/prodip-core  the agent: model client, tools, permissions, sandbox, sessions, plugins
crates/prodip       the binary: command line, terminal interface, banner
docs/               decisions and architecture
A new file goes in the directory whose role matches; a new directory is asked for.

## Project facts
- The OpenRouter key comes from `OPENROUTER_API_KEY`, or a login saved by
  `/login` (decision D-024); tests never call the real API (a local test
  server stands in).
- `aws-lc-rs` (prodip-core) gives SHA-256 and random bytes for browser
  sign-in; it is the crypto rustls already uses, so it adds no crate.
- `rustix` (prodip, Unix only) gives `poll()`, so the question for the
  terminal's background ends at its time limit; crossterm already brings it
  in (decision D-036).
- Codex CLI is written in Rust: when a problem comes from choosing Rust, see
  how Codex solved it (decision D-019).

## Notes
- Decisions and anything longer live in `docs/`; read only when relevant.
