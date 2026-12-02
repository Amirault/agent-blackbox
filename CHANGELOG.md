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
- Claude Code events carry their tool id as `meta.tool_call_id`, like every
  other source (was `meta.tool_use_id`).

### Fixed

- Warp: conversations Warp dropped from `agent_conversations` / `agent_tasks`
  are exported from their remaining prompts and commands (thousands of
  prompts were silently left out); exchanges the agent opened itself, with no
  user input, are skipped instead of reported as schema failures.
- Warp: task blobs of any size are walked (the largest ones were dropped).
- Warp: a full export is about 5× faster (memory-mapped reads, one pass per
  table).
- Langfuse: changed sessions are fetched 8 at a time and `--conversation`
  reads only that session (5× faster for one conversation); the
  missing-credentials error no longer asks for the optional `LANGFUSE_HOST`.
- oz: every run id is checked before `oz` is called.
- Every exported line is strict JSON: a lone UTF-16 surrogate in a source is
  written as U+FFFD.
- `--since` / `--until` reject days that do not exist (`2026-11-31`) and accept
  a space-separated datetime (`2026-09-25 18:30:02`).
- Clearer messages: `-h` on stdout, a hint for the removed `--id` /
  `--sessions`, a `--conversation` outside the time window is no longer
  called unknown, the tally quotes the `--grep` text and reads `1 session`.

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
- Re-export stored Claude Code files once with `--no-merge`: their tool id key
  changed, so a merge would keep both copies of each tool event.

## [0.2.0] — 2026-10-27

- Rewrite of the CLI in Rust, byte-identical output to the TypeScript version.

[0.3.0]: https://github.com/Amirault/agent-blackbox/releases/tag/v0.3.0
