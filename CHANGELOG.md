# Changelog

All notable changes to agent-blackbox. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.3.0] — 2026-12-01

First release as **agent-blackbox**, the standard multi-source session exporter.
It continues `agent-session-capture`, whose history it keeps.

### Added

- `--source oz`: headless Warp `oz agent run` runs, read through the `oz` CLI
  (`--oz-runs`) or from saved runs (`--oz-dir`), token usage included.
- `--until <ISO-8601>`: upper bound on a conversation's last activity; a bare
  date includes that whole day.
- `--grep <text>`: export only the conversations that mention a text, ignoring
  case; unchanged conversations are matched against their stored file.
- Langfuse: the session header records the session's `userId` as `user`.
- Prebuilt binaries for macOS (Apple silicon, Intel) and Linux on each release.

### Changed

- Export is the only mode: `agent-blackbox --source <source> [filters]`.
- The binary, crate and repository are named `agent-blackbox`; the wrapper's
  environment variables are `AGENT_BLACKBOX_BIN`, `AGENT_BLACKBOX_CARGO_RUNNER`.
- `capture.sh` writes to `<main checkout>/.agent-blackbox/` (was `.agent-captures/`).
- A missing Claude Code transcript root fails naming the directory instead of
  exporting nothing.

### Removed

- The `--id` capture mode, its bundles and the `CAPTURE_MARKER` convention,
  labels included. Grouping sessions by task belongs to tools built on top.
- `--sessions`: sessions are the only mode.

### Migrating from agent-session-capture

- Drop `--sessions` from your commands; replace `--id <id>` exports by an
  export filtered with `--grep`, `--since` / `--until` or `--conversation`.
- Rename `.agent-captures/` to `.agent-blackbox/` to keep merging into your
  stored files (or pass `--out .agent-captures`).
- Rename `AGENT_CAPTURE_*` environment variables to `AGENT_BLACKBOX_*`.

## [0.2.0] — 2026-10-27

- Rewrite of the CLI in Rust, byte-identical output to the TypeScript version.

[0.3.0]: https://github.com/Amirault/agent-blackbox/releases/tag/v0.3.0
