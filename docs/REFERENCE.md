# Reference

Reads local and remote agent session stores and exports **every conversation**
as one raw JSONL file, ordered causally while preserving each conversation's
original message order, ready for whatever analysis comes next (prompt quality,
agent decisions, execution time, …). Filters narrow the export to a time range,
a text the conversation mentions, or one conversation.

Supported sources:

- `warp`: Warp's local SQLite database.
- `claude-code`: Claude Code JSONL transcripts under `~/.claude/projects`.
- `hermes`: Hermes' canonical `<HERMES_HOME>/state.db` SQLite store.
- `langfuse`: a Langfuse project (e.g. an agent tracing from a server), read
  through the v2 observations endpoint (`GET /api/public/v2/observations`).
- `datadog`: a Datadog LLM Observability organization, read through the
  export API (`GET /api/v2/llm-obs/v1/spans/events`).
- `oz`: headless Warp `oz agent run` runs, read from Warp's server through the
  `oz` CLI, or from runs saved as JSON.

It is schema-less where a source schema is opaque (notably Warp's protobuf
`agent_tasks.task` blob) and read-only against the live stores.

---

## What it does

1. **Enumerates** the store's conversations, each with a source-native
   last-activity stamp, and keeps those inside `--since` / `--until` (and
   `--conversation`).
2. **Gathers** only the conversations whose stamp changed since the last export,
   mapping every record to one event schema:
   - Claude Code `type: "user"` entries → prompts and tool results
     (`kind: "query"` / `kind: "tool_result"`); `type: "assistant"` content
     blocks → assistant text and tool calls (`kind: "agent_message"` /
     `kind: "tool_call"`).
   - Hermes `user`, `assistant`, and `tool` messages → prompts, assistant text,
     tool calls, and tool results. Inactive compacted rows are retained with
     `active` / `compacted` metadata so the original history is not lost.
   - Langfuse observations → a root observation's input (`query`), a
     `GENERATION` output (`agent_message`), a `TOOL`/`SPAN` input and output
     (`tool_call` / `tool_result`, sharing `meta.tool_call_id` = observation id);
     inputs are stamped at the observation's `startTime`, outputs
     (`agent_message`, `tool_result`) at its `endTime` (else `startTime`), and
     `meta.session_source` is the `agent` named in the trace root's metadata.
     A `GENERATION` carries `meta.model` and `meta.usage` (its `usageDetails`,
     e.g. `input`, `output`, `cache_read_input_tokens`) when Langfuse recorded
     them; one with usage but no text is an `agent_message` with empty content.
   - Datadog LLM Observability spans → a root `agent` span's input (`query`)
     and output (`agent_message`), an `llm` span's output (`agent_message`,
     with `meta.model` and `meta.usage`, its `*_tokens` metrics; one with tokens
     but no text has empty content), a `tool` span's input and output
     (`tool_call` / `tool_result`, sharing `meta.tool_call_id` = its
     `metadata.tool_id`, else its span id; a tool recorded without input —
     Claude Code's default — is named by its tool). Other spans (`task`,
     `workflow`, sub-agents) write no event. Inputs are stamped at the span's
     start, outputs at its end; every event carries `meta.span_id`,
     `span_kind`, `trace_id` and `ml_app`.
   - Oz: every message of the conversation's steps (nested steps included, in
     `timestamp` order) → a user `text` is the `query`, an assistant `text` an
     `agent_message`, an assistant `action` a `command` when it is
     `run_command` (`content` = `input.command`) else a `tool_call` (`content` =
     the JSON `input`), both with `meta.tool` (its `name`), `meta.tool_call_id`
     (its `id`) and `meta.fields` (its `input`); a `tool` `action_result` is a
     `tool_result` with `meta.tool_call_id` (`action_id`) and, for a finished
     command, `content` = `command_finished.output` and `meta.exit_code`, else
     the JSON `output`. Assistant events carry `meta.model` (the run's
     `agent_config.model_id`); every event carries `meta.exchange_id` (the
     message's `request_id`) and `meta.run_id`; the first one also `meta.usage`,
     the run's `request_usage`. `ts` is the message `timestamp`, its fraction
     padded to nine digits so it sorts as text. Other content (`system` todo
     events) is not exported. Long values are truncated as in Compaction below.
   - Warp reads three tables: `ai_queries` → user prompts (`kind: "query"`),
     `blocks` → shell command executions (`kind: "command"`, subagent blocks
     included), `agent_tasks` → assistant text recovered by walking the protobuf
     `task` blob (`kind: "agent_message"`).
3. **Filters** by `--grep`: only conversations with an event whose content
   contains the text (ignoring case) are written; `--kind` restricts the search
   to events of those kinds (e.g. `command,tool_call`: what the agent ran, not
   what it read or was told).
4. **Orders** each conversation causally (a tool result never precedes its call,
   even across a clock regression), merges it **decay-safe** with its stored file
   and assigns a per-conversation `seq`.
5. **Writes** `<out>/sessions/<conversation>.jsonl` atomically.

What one conversation holds, per source:

- **Claude Code** — one `sessionId`: the `<session>.jsonl` transcript plus its
  `<session>/subagents/agent-*.jsonl` files, so subagent events join their
  parent's file. Its stamp is the latest mtime of those files (ISO-8601 UTC).
- **Hermes** — a lineage root of `sessions` plus its compression continuations
  and delegate subagents (followed through `parent_session_id`); `/branch`,
  generic and tool children get their own file. Its stamp is the latest message
  timestamp of the group (ISO-8601 UTC); every event carries the root's id.
- **Langfuse** — a `sessionId` (every trace whose root carries it), or a trace
  without session, named by its `traceId`. One content-less pass
  (`fields=core,basic,time`, from `--since` on, else the whole project)
  enumerates them; the stamp is the latest `updatedAt` that pass sees. Only the
  changed sessions are then fetched, trace by trace. With `--since`, a trace
  whose root started before the cutoff is looked up by `traceId` to find its
  session, and a changed session first lists its roots by `sessionId`, so its
  file also holds its traces started before the cutoff. The header records the
  session's `userId` as `user`.
- **Datadog** — a `session_id:` tag, or a trace without session, named by its
  `trace_id`. One listing (from `--since` on, else the 15-day retention window)
  enumerates them; the stamp is
  the latest span end. With `--since`, a changed session is listed again by
  its `session_id` tag, so its file also holds its spans started before the
  cutoff. The header records the `user.email` tag as `user`.
- **Oz** — one run's conversation, stamped with the run's `updated_at`.
- **Warp** — one `conversation_id`; subagent tasks and blocks share it. The stamp
  is the `MAX` of `agent_conversations.last_modified_at` and
  `agent_tasks.last_modified_at`. Warp keeps only its latest conversations in
  those two tables (200 on a real store); an older conversation whose prompts or
  commands are still in `ai_queries` / `blocks` is exported too, stamped with
  their latest `start_ts`.
- **Claude Code, forked transcripts** — a record belongs to the conversation of
  its own `sessionId`. A transcript forked from another session holds lines of
  that other session, which go to its file: the fork's own file can then hold
  only a header, or a `tool_result` whose call is in the other file.

### Safety

The live Warp DB is opened **read-only**: no row is ever written. All work runs
against a `VACUUM INTO` snapshot (committed WAL pages included) that is itself
opened read-only and deleted when the run finishes. As with any reader of a
WAL-mode SQLite database, SQLite may touch the mtime of Warp's `-shm` file.

The Hermes DB is opened directly with SQLite `readonly` + `fileMustExist` inside
one deferred read transaction, so lineage resolution and message reads see one
consistent snapshot including committed WAL frames. Do not make a plain
filesystem copy of a live WAL database for `--hermes-db-path`; use a SQLite
backup or `VACUUM INTO` when a copied fixture is required.

Langfuse is only read (`GET /api/public/v2/observations`): nothing is written to
the project, and the keys are never printed nor written to a file. Datadog is
only read the same way (`GET /api/v2/llm-obs/v1/spans/events`).

---

## Prerequisites

- macOS for Warp's default DB path (the other sources work on any platform with
  a readable store)
- A Rust toolchain (`cargo`, stable >= 1.88) to build the binary, or a prebuilt binary
- A Langfuse project and its public/secret keys (for `--source langfuse`)
- A Datadog API key and application key, the latter with the LLM Observability
  read scope (for `--source datadog`)
- The `oz` CLI, logged in (for `--source oz --oz-runs`)

For `--source warp`, the default Warp DB path is:

```text
~/Library/Group Containers/2BBY89MBSN.dev.warp/Library/Application Support/dev.warp.Warp-Stable/warp.sqlite
```

## Install

```bash
git clone https://github.com/Amirault/agent-blackbox.git
cd agent-blackbox
cargo install --locked --path .   # puts agent-blackbox on your PATH (~/.cargo/bin)
```

`capture.sh` does not need the install step: it builds `target/release/agent-blackbox`
with `cargo build --release` on first use (and again after the sources change). Without
`cargo`, it falls back to an `agent-blackbox` binary on `PATH`; set `AGENT_BLACKBOX_BIN`
to run a prebuilt binary explicitly (the binary is self-contained, SQLite included).

## Usage

Go through the `capture.sh` wrapper from **your project's** directory:

```bash
/path/to/agent-blackbox/capture.sh --source claude-code
```

It builds the release binary on first use, runs the CLI from your current directory
and defaults `--out` to the **main git checkout's** `.agent-blackbox/` store, so an export
made in a disposable git worktree survives the worktree's removal (Langfuse, Datadog and oz
exports land in its `langfuse/`, `datadog/` and `oz/` sub-stores). Set
`AGENT_BLACKBOX_CARGO_RUNNER="mise exec rust@stable --"` (or similar) to run cargo through a
version manager, or `AGENT_BLACKBOX_BIN=/path/to/agent-blackbox` to use a prebuilt binary.
Every other flag is passed through; an explicit `--out` wins.

The raw binary resolves the default `--out out` relative to the cwd it is run from.

```bash
agent-blackbox --source warp
agent-blackbox --source warp --out /tmp/sessions --db-path /path/to/warp.sqlite
agent-blackbox --source warp --since 2026-07-01 --until 2026-07-31      # July only
agent-blackbox --source claude-code --grep "checkout bug"              # only conversations mentioning it
agent-blackbox --source claude-code --claude-root /path/to/.claude/projects
agent-blackbox --source hermes --hermes-db-path /path/to/state.db
agent-blackbox --source langfuse --langfuse-env /path/to/capture.env
agent-blackbox --source oz --oz-runs <run-id>,<run-id>
agent-blackbox --source oz --oz-dir ./oz-runs
agent-blackbox --source warp --conversation <cid>                       # exactly one
```

**Hermes.** A shell tool inherits the current profile's `HERMES_HOME`, so this works
directly from Hermes. Without `HERMES_HOME`, the fallback matches Hermes itself:
`~/.hermes/state.db` on POSIX and `%LOCALAPPDATA%\hermes\state.db` on Windows. Other
profiles are not scanned automatically.

**Langfuse.** Reads with `LANGFUSE_HOST` (default `https://cloud.langfuse.com`),
`LANGFUSE_PUBLIC_KEY` and `LANGFUSE_SECRET_KEY`, each taken from the environment, else
the `--langfuse-env` file, else `~/.config/langfuse/capture.env` (dotenv lines; keep it
outside any repository). Missing keys exit `2`; an API or network failure exits `1`
naming the HTTP status and host (`error: Langfuse API 401 at https://cloud.langfuse.com`)
and leaves the stored files untouched.

**Datadog.** Reads with `DD_API_KEY`, `DD_APP_KEY` and `DD_SITE` (default
`datadoghq.com`, e.g. `datadoghq.eu`; a full URL names the API host itself), each taken from the
environment, else the `--datadog-env` file, else `~/.config/datadog/capture.env`.
Missing keys exit `2`; an API or network failure exits `1` naming the HTTP status
and host (`error: Datadog API 403 at https://api.datadoghq.com`).

**Oz.** A headless `oz agent run` writes only its shell commands to Warp's local SQLite;
Warp's server keeps the run and its conversation. Give the runs as
`--oz-runs <run-id>[,<run-id>…]` (the ids printed on the first lines of `oz agent run`),
read with the `oz` CLI on `PATH` and its current login (`oz run get <run-id> --output-format json`,
then `oz run conversation get <conversation-id> --output-format json`), and/or as
`--oz-dir <dir>`: every `*.json` file in it holds one saved run,
`{"run": <oz run get>, "conversation": <oz run conversation get>}`. Neither flag exits `2`;
an `oz` failure (not installed, not logged in, unknown run) exits `1` naming the `oz`
command.

The run reports one line per written file, then a tally:

```text
wrote out/sessions/<cid>.jsonl (42 events)
87 sessions: 3 written, 84 unchanged, 0 untouched
```

With `--grep`, the tally adds `N not matching --grep <text>`. Guard warnings and skipped
rows are reported one per line under `warnings:`, never as bare counts; a skipped
row does not fail the run. Written files and the tally go to stdout; warnings,
errors and the "nothing written" reasons go to stderr; `-h` prints the usage to
stdout.

### CLI flags

| Flag                      | Description                                                                                                         |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| `--source <source>`       | `warp`, `claude-code`, `hermes`, `langfuse`, `datadog`, or `oz`; required.                                          |
| `--since <ISO-8601>`      | Only conversations whose last activity is at/after it.                                                              |
| `--until <ISO-8601>`      | Only conversations whose last activity is at/before it; a bare date includes that whole day.                        |
| `--grep <text>`           | Only conversations with an event whose content contains the text, ignoring case.                                   |
| `--kind <kinds>`          | With `--grep` only: search only events of these comma-separated kinds (`query`, `agent_message`, `command`, `tool_call`, `tool_result`).|
| `--conversation <cid>`    | Exactly one conversation, always re-read (debugging).                                                               |
| `--no-merge`              | Replace stored files instead of merging (default: merge decay-safe); downgrades guard failures to warnings.        |
| `--out <dir>`             | Output directory (default `out`; `capture.sh` defaults to the main checkout's `.agent-blackbox/`).                  |
| `--db-path <path>`        | Override the live Warp DB path (`--source warp`).                                                                   |
| `--claude-root <dir>`     | Override Claude Code transcript root (`--source claude-code`, default `~/.claude/projects`).                        |
| `--hermes-db-path <path>` | Override Hermes `state.db` (`--source hermes`, default `$HERMES_HOME/state.db`).                                    |
| `--langfuse-env <file>`   | Langfuse credentials file read after the environment (`--source langfuse`, then `~/.config/langfuse/capture.env`). |
| `--datadog-env <file>`    | Datadog credentials file read after the environment (`--source datadog`, then `~/.config/datadog/capture.env`).   |
| `--oz-runs <ids>`         | Comma-separated `oz agent run` run ids, read through the `oz` CLI (`--source oz`).                                  |
| `--oz-dir <dir>`          | Directory of saved runs, one `{"run":…,"conversation":…}` per `*.json` file (`--source oz`).                       |
| `-h, --help`              | Print usage.                                                                                                        |

### Exit codes

| Code | Meaning |
| ---- | ------- |
| `0`  | At least one conversation written, or everything already up to date. |
| `1`  | Zero conversations enumerated (`--since` too recent, `--until` too early, unknown `--conversation`) or none matching `--grep`, or a read/guard failure (a Langfuse or Datadog API or `oz` failure included; stored files untouched). |
| `2`  | Usage error (bad or missing flag, unparseable `--since` or `--until`, empty `--grep`, `--kind` without `--grep` or with an unknown kind, an oz run id that starts with `-`, `--source oz` without `--oz-runs` / `--oz-dir`), or missing Langfuse or Datadog credentials. |

---

## Layout and incremental semantics

Each conversation is written to `<outDir>/sessions/<file>.jsonl` (atomic write:
tmp file + rename). The file name is the conversation id when that is already a
safe single path segment (`[A-Za-z0-9._-]+`, not `.`/`..`); anything else is
sanitized plus a digest suffix, so a conversation id can never traverse out of
`sessions/`.

Re-runs are incremental:

- a conversation whose stored `last_modified` equals the fresh stamp is
  **unchanged** — not re-read, not rewritten (raw string equality, no parsing);
- each gathered conversation is merged **decay-safe** with its stored file (fresh
  events primary, stored events fill gaps left by ring-buffer eviction), then
  re-ordered and re-`seq`'d;
- stored files outside this run's enumeration (source eviction, a time window, a
  `--conversation` pick, a `--grep` miss) are **untouched** — the files are the
  durable record, never GC'd.

Guards: a corrupt session file, a header-vs-filename conversation mismatch, or a
file of another source for a conversation this run gathers fails the run loudly
(nothing overwritten) unless `--no-merge` downgrades each violation to a warning
and replaces the file. `--no-merge` never reads a stored file's events, so a
corrupt event line is replaced without a warning. The local sources share `sessions/`: a file of another
source is otherwise left untouched.

---

## Output format

Strict NDJSON: one JSON object per physical line (newlines inside values are
escaped as `JSON.stringify` escapes them, so no value spans multiple lines). The
file ends with a trailing newline.

**Line 1 — session header:**

```json
{
  "type": "session_header",
  "conversation_id": "…",
  "source": "warp",
  "last_modified": "2026-06-30 10:30:22",
  "extracted_at": "2026-06-30T10:45:00.000Z"
}
```

`last_modified` is the source-native last-activity stamp. `user` is added only
when the source records who ran the conversation (Langfuse `userId`, Datadog
`user.email` tag).

**Every subsequent line — one event:**

```json
{
  "conversation_id": "…",
  "seq": 1,
  "ts": "2026-06-30 10:10:00.000000",
  "role": "user",
  "kind": "query",
  "content": "fix the login redirect",
  "meta": { "cwd": "/…", "model": "…", "git_branch": "main", "exchange_id": "…" }
}
```

Fields:

- `seq` — monotonic within the conversation; events are causally ordered while
  the conversation keeps its original message order.
- `role` — `user` | `assistant` | `tool`.
- `kind` — `query` | `agent_message` | `command` | `tool_call` | `tool_result`.
- `meta` — source- and kind-specific. Every source pairs a `tool_call` with its
  `tool_result` through `meta.tool_call_id`, and names the tool in `meta.tool`.
  Other keys: `output` and `exit_code` (Warp commands), `cwd`, `git_branch`,
  `model`, `exchange_id`, `block_id`, `task_id`, `task_event_index`,
  `subagent_task_id`, `field_path`, `message_kind`, `fields`, `skills`, `repeat`,
  `merged_count`, `truncated`, `original_len`, `confidence` (Warp agent
  messages); `source_file`, `source_line`, `uuid`, `parent_uuid`,
  `is_sidechain`, `claude_version`, `input`, `message_id`, `message_kind`
  (Claude Code); `message_id`,
  `message_event_index`, `active`, `compacted`, `input` (Hermes); `session_source`
  (Langfuse); `span_id`, `span_kind`, `trace_id`, `ml_app`, `usage`
  (Datadog); `run_id`, `usage` (oz).
- Content is kept whole: prompts, tool inputs, tool results and command outputs
  are never truncated. Only Warp agent messages (see Compaction) and oz values
  over 2,000 characters are shortened, with the original length noted.

### Compaction (`agent_message` events)

Walked protobuf nodes are compacted to reduce noise without losing signal:

- **Drop** base64-looking residue (>= 16 chars the walker could not unfold) and
  pure UUIDs.
- **Dedupe** identical `(field_path, value)` pairs onto one survivor with a
  `repeat` count (only present when > 1).
- **Truncate** values > 2000 chars to `head(1000) + …[truncated len=N]… + tail(500)`
  with `truncated: true` and `original_len`.
- **Collapse streaming deltas** (`warp/collapse_deltas.rs`, after the schema overlay):
  Warp streams a `tool_call`/`tool_call_result` incrementally as many separate
  `Message` occurrences that each set one leaf field. These are grouped by
  shared `tool_call_id` into one event carrying a `fields` map (relative
  field path -> value) plus `meta.tool_call_id`. When the same relative path
  recurs with a _different_ value — e.g. `diffs.file_path` for each file in a
  multi-file `apply_file_diffs` call — the value becomes an array instead of
  being overwritten, so sibling repeated-field items are never silently
  dropped. `updated_skills_context` fan-out (one leaf per skill field) is
  reconstructed into a `meta.skills` summary list (`{path, name}` per skill)
  instead of one event per field. Any other consecutive same-`message_kind`
  deltas of one entity (e.g. a streamed `agent_output.text` growing chunk by
  chunk) are merged onto their final value with `meta.merged_count`.
  `agent_reasoning`, `user_query`, `update_todos`, and
  `messages_received_from_agents` are never grouped or merged away.
- **Dedupe static context across task rows** (`warp/envelope_dedupe.rs`): per
  conversation, keep the first identical `updated_skills_context` set and
  `context.project_rules` payload. Later copies are removed; if a tool event also
  carries signal fields, only the repeated envelope fields are stripped. Changed
  rule content and all signal events remain intact.

If a task blob's walk hit malformed bytes, its events carry
`meta.confidence: "heuristic"`.

### Schema-aware field paths (`agent_message` events)

The walker is schema-less (it never assumes a schema, so it never silently
lies), but recovered field paths are then **renamed** against Warp's protobuf
schema (`warp.multi_agent.v1.Task` and friends, from
[`warpdotdev/warp-proto-apis`](https://github.com/warpdotdev/warp-proto-apis)).

**Where the schema comes from.** Warp's protos are AGPL-3.0, so this MIT binary
ships neither the `.proto` files nor a table derived from them. On the first
`--source warp` export, agent-blackbox downloads the 15 protos at the pinned
revision (`SCHEMA_REV` in `src/adapters/warp/proto_fetch.rs`) plus protobufjs'
`descriptor.proto`, refuses any file whose SHA-256 differs from its pin, caches
them (`~/Library/Caches/agent-blackbox/warp-proto/<rev>/` on macOS,
`$XDG_CACHE_HOME` or `~/.cache` elsewhere) and builds the table for the run; later
runs read the cache. The protos are fetched for your own use and never
redistributed. `AGENT_BLACKBOX_WARP_PROTOS=<dir>` reads a local copy instead
(`<dir>/<name>.proto`, `<dir>/google/protobuf/descriptor.proto`, any revision, not
checksum-checked). Offline on a first run, or when the download fails, paths stay
numbered with one `warning: Warp field names unavailable (…)` line, and the export
still runs.

For each walked node the overlay:

- rewrites the numbered path to a semantic one, e.g. `5.4.2.1` →
  `messages.tool_call.run_shell_command.command`;
- extracts two oneof variants that drive decision tracing, emitted in `meta`:
  - `message_kind` — the `Message` oneof variant (`user_query`, `tool_call`,
    `tool_call_result`, `agent_output`, `agent_reasoning`, …);
  - `tool` — the `ToolCall` oneof variant (`run_shell_command`, `grep`,
    `apply_file_diffs`, `subagent`, `read_files`, …).
- validates every path segment against the schema and, on any disagreement
  (an absent field number, a leaf the walker recursed past, or a message field
  emitted as a string), keeps the original numbered path and sets
  `meta.confidence: "schema-mismatch"`. It never silently relabels.

If your installed Warp is newer or older than the pinned rev, a larger share of
paths fall back to numbered form with `schema-mismatch` (still correct, just
less readable): point `AGENT_BLACKBOX_WARP_PROTOS` at a matching copy, or bump
`SCHEMA_REV` and the pins in `proto_fetch.rs`. Streaming deltas are collapsed
(see Compaction) only when the schema names their `tool_call_id`, so a Warp export
without the schema holds many more `agent_message` events.

---

## Project layout

Ports & adapters (clean architecture), one Cargo package at the repository root:

```text
src/
  main.rs                 — binary entry point: run the CLI, print, exit
  cli/
    mod.rs                — argument parsing (Node `util.parseArgs` strict-mode contract), wiring
    report.rs             — the run report: written files, tally, warnings, exit code
  domain/                 — pure models and rules: ports (SessionReader, SessionStore), stamps,
                            causal sort, decay-safe merge, --grep, skip-unchanged
  usecases/
    extract_sessions.rs   — enumerate → gather changed → filter → order → merge → write
  adapters/
    claude_code/          — Claude Code transcripts
    hermes/               — Hermes state.db
    langfuse/             — Langfuse reader, HTTP client and the lister port it injects
    datadog/              — Datadog LLM Observability reader, HTTP client and its lister port
    oz/                   — oz runs reader and the run store (oz CLI or saved JSON)
    warp/                 — Warp reader, read-only snapshot, table readers, protobuf walk,
                            schema overlay, delta collapsing, envelope dedupe
    jsonl/                — the JSONL session store: file reading, atomic sink, file names
    sqlite_readable_db.rs, compact.rs, parallel.rs — shared by several sources
  js/                     — the JavaScript semantics the output contract depends on (the tool
                            was first written in TypeScript)
  tests/                  — unit tests, Given/When/Then (+ fixtures/), including the
                            architecture test enforcing the dependency rule
tests/                    — CLI integration tests (run the built binary)
```

The use case depends only on the ports; every source is a sibling adapter
implementing `SessionReader`, and the JSONL store implements `SessionStore`.

## Develop

```bash
cargo build --release              # target/release/agent-blackbox
cargo test                         # unit + CLI integration tests
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

**Warp schema and licensing.** No Warp proto (AGPL-3.0) is vendored here, nor any
table derived from one: the binary fetches them at run time (see Schema-aware field
paths). Tests never reach the network: unit tests use a small hand-trimmed schema
(`src/tests/fixtures/test_proto_schema.rs`) and an injected fetcher, CLI tests a
hand-written stand-in `task.proto` (`tests/fixtures/warp-protos/`). To bump the rev,
change `SCHEMA_REV` and the 16 SHA-256 pins in `src/adapters/warp/proto_fetch.rs`;
no `protoc` and no protobuf library are needed.

Tests use file-backed fixture DBs (no real store needed) and an in-memory or loopback
(`127.0.0.1`) fake of the Langfuse v2 and Datadog LLM Observability endpoints (never
the real APIs), and follow
Given/When/Then.

## Limitations

- **Stores forget.** Warp's `ai_queries` is capped at ~10,000 rows (a ring
  buffer) and old prompts are evicted. Export often: a later export merges fresh +
  stored decay-safe, so evicted events survive in the stored file. Always go
  through the tool rather than editing a stored file; `--no-merge` replaces one
  (e.g. after a corrupt file is removed).
- **Time filters use the last activity.** `--since` / `--until` compare the
  conversation's last-activity stamp: a conversation started inside the range
  but still active after `--until` is left out.
- **Warp's first export needs the network** once, to fetch the protos (≈ 180 KB);
  without it, field paths stay numbered for that run.
- **Langfuse is as fast as its API.** Each request can take seconds and the
  endpoint pages one cursor after the other, so a `--since` window is read as
  up to 256 time slices, 8 at a time, over one kept-alive connection. When the
  changed conversations hold more traces than twice the window's pages (a
  first export), their content comes from one content pass over the window;
  otherwise (a re-run with few changes) trace by trace. A trace started before
  `--since`, and each session's older traces, are still read alone.
- **Langfuse stamps with `--since`** cover the observations the windowed pass
  sees: a later update to an observation started before the cutoff, with no
  newer change in the window, stays stale in the file until a run without
  `--since`.
- **Datadog keeps 15 days, and lists them on every run.** LLM Observability keeps
  spans 15 days: a conversation older than that is no longer exported. The API
  has no content-less listing, so a re-run reads every span of the window again
  (only changed conversations are written).
- **Claude Code's Datadog spans carry no text.** Its OpenTelemetry export sends
  no prompt, answer, tool input nor tool output: a `--source datadog` export of
  Claude Code sessions holds models, token counts and tool names only.
- **Warp task events carry `last_modified_at` as `ts`** — the protobuf walk has
  no per-message timestamp yet, so a conversation's agent messages keep their
  source order under the causal sort.
- A Warp conversation evicted from every table (`agent_conversations`,
  `agent_tasks`, `ai_queries`, `blocks`) is no longer enumerated — but its
  exported file is never deleted.
- **Without the generated Warp schema** (see Develop), Warp agent messages keep
  numbered field paths and no `message_kind` / `tool`: tool calls and results
  stay `agent_message` events and streamed deltas are not collapsed.
- **Memory grows with the store**: the changed conversations of a run are held
  in memory until written (about 2.7 GB peak for a 3.6 GB Claude Code store and
  2.5 GB for a 626 MB Warp database on a first export; a re-run with few changes
  stays small).
- **`did_execute`** (blocks) is read but not currently emitted in event `meta`.
- Warp default DB discovery is macOS-specific.
