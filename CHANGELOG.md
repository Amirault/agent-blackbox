# Changelog

All notable changes to agent-blackbox. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.8.0] — 2026-12-08

### Added

- `--source datadog`: the sessions of a Datadog LLM Observability organization,
  read-only through the export API (`GET /api/v2/llm-obs/v1/spans/events`). A
  conversation is a span's `session_id` tag, else its trace. A root `agent`
  input is the `query`, an `llm` output an `agent_message` with its `model` and
  token counts, a `tool` span a `tool_call` and its `tool_result`. Credentials: `DD_API_KEY`, `DD_APP_KEY`
  and `DD_SITE` from the environment, `--datadog-env`, or
  `~/.config/datadog/capture.env`. `capture.sh` stores it in `datadog/`.

## [0.7.0] — 2026-12-07

### Added

- Langfuse: a `GENERATION` writes its `model` and `usage` (its
  `usageDetails`: `input`, `output`, `cache_read_input_tokens`, …) into the
  event meta, so a session's tokens and cost can be counted. A generation with
  usage but no text (a tool-use turn) is an `agent_message` with empty
  content; usage that counts no token makes no event.

### Fixed

- A session stored before 0.7.0 merges with its fresh read instead of keeping
  each generation twice. Its usage arrives only when it is read again: re-export
  it with `--conversation <id>` (an unchanged session is otherwise skipped).

## [0.6.0] — 2026-12-07

### Changed

- Langfuse reads several times faster: a `--since` window is listed as time
  slices in parallel over one kept-alive connection, and a first export takes
  the content of the window's traces from one pass instead of one request per
  trace. A real 30-day export went from 33 min to 5.4 min; one day from 170 s
  to 40 s.

### Fixed

- Langfuse: an observation the API returned twice while paging is exported
  once (a real 30-day export held 3,266 such duplicated events). Observation
  ids repeat across traces, so a duplicate is the same trace and id.

 — 2026-12-04

### Changed

- `capture.sh` passes ShellCheck with every optional rule enabled
  (`.shellcheckrc`); no behaviour change.

## [0.5.0] — 2026-12-04

### Changed

- The crate builds under a strict lint set (clippy `all` + `pedantic`, no
  `unwrap`/`expect`/`panic`, no unchecked indexing or slicing, no unchecked
  `as` casts): input that used to abort the run now ends in a typed error or
  is skipped. Exports of real Claude Code and Warp stores are byte-identical
  to 0.4.0.
- Claude Code transcripts are matched by extension, ignoring case
  (`.JSONL` is read too).

## [0.4.0] — 2026-12-02

### Added

- `--kind <kinds>`: with `--grep`, search only events of these kinds (`query`,
  `agent_message`, `command`, `tool_call`, `tool_result`). `--kind
  command,tool_call` finds what an agent actually ran, not what it read or was
  told.
- Warp field names in every published binary: on the first Warp export, Warp's
  protobuf schemas are downloaded at a pinned revision, checked against pinned
  SHA-256 and cached in the user cache directory; Warp agent messages carry
  `messages.tool_call.run_shell_command.command` rather than `5.4.2.1`, plus
  `meta.message_kind` and `meta.tool`, and streamed deltas collapse (a real
  626 MB store went from 1.1 M to 94 k events, 73 % of agent-message paths
  named). `AGENT_BLACKBOX_WARP_PROTOS=<dir>` reads a local copy.

### Changed

- The binary ships no AGPL content: the build-time schema generator
  (`examples/gen-schema-lookup.rs`, `build.rs`, `generated/`) is gone.
- Offline on a first Warp export, field paths stay numbered with one warning
  line; the export still runs.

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

[0.4.0]: https://github.com/Amirault/agent-blackbox/releases/tag/v0.4.0
[0.3.0]: https://github.com/Amirault/agent-blackbox/releases/tag/v0.3.0
