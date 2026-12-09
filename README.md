<div align="center">

# ✈️ agent-blackbox

### The black box of your coding agents. Every session they ran, back in one place.

Claude Code · Hermes · Warp (incl. headless `oz` runs) · Langfuse · Datadog LLM Observability → one chronological, greppable JSONL per conversation.

[![CI](https://github.com/Amirault/agent-blackbox/actions/workflows/ci.yml/badge.svg)](https://github.com/Amirault/agent-blackbox/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/rust-1.88%2B-b7410e)

</div>

## What is it?

You work with AI agents all day. Weeks later you want to know what actually happened — which
prompt led to that change, which commands ran, how long a task took, what the agent said before
it gave up. That history exists, but every runtime keeps it in its own place and shape: Claude
Code in JSONL transcripts, Hermes and Warp in SQLite, server-side agents in Langfuse or Datadog. Some of them
quietly forget it.

**agent-blackbox reads them all, read-only, and writes every conversation to one JSONL file** —
prompts, answers, tool calls and tool results, subagents included, in order, with the same event
schema whatever the source. Then you narrow it down: a time range, a text the conversation
mentions, or one conversation.

<div align="center">

![Three Claude Code sessions, two of them about a cart discount, exported and filtered with --grep](docs/demo/demo.gif)

<sub>Recorded from three real headless <code>claude -p</code> runs; the window is a re-enactment,
the prompts, commands and export output are real.
<a href="docs/demo/render.py">How it was made</a></sub>

</div>

## ⚡ In 60 seconds

**0 · Install once** — a prebuilt binary from the
[latest release](https://github.com/Amirault/agent-blackbox/releases/latest) (macOS, Linux), or
with a [Rust](https://rustup.rs) toolchain:

```bash
cargo install --locked --git https://github.com/Amirault/agent-blackbox
```

**1 · Export** — name the agent you used:

```bash
agent-blackbox --source claude-code --out .agent-blackbox
# wrote .agent-blackbox/sessions/7a6b0c2e-….jsonl (14 events)
# …
# 87 sessions: 87 written, 0 unchanged, 0 untouched
```

`--source` is `claude-code`, `hermes`, `warp`, `langfuse`, `datadog` or `oz` (headless Warp runs).

**2 · Narrow it down**

```bash
agent-blackbox --source warp --since 2026-11-01 --until 2026-11-30   # one month
agent-blackbox --source claude-code --grep "checkout bug"            # conversations that mention it
agent-blackbox --source hermes --conversation <id>                   # exactly one
```

**3 · Read it** — it's plain JSONL:

```bash
jq -r 'select(.kind=="query") | "\(.ts)  \(.content)"' .agent-blackbox/sessions/*.jsonl
```

## 🎛️ Filters

| Flag | Keeps |
| --- | --- |
| `--since <ISO-8601>` | Conversations whose last activity is at or after it. |
| `--until <ISO-8601>` | Conversations whose last activity is at or before it — a bare date includes that whole day. |
| `--grep <text>` | Conversations with an event whose content contains the text, ignoring case. |
| `--kind <kinds>` | With `--grep`: only events of these kinds are searched (`query`, `agent_message`, `command`, `tool_call`, `tool_result`), e.g. `--kind command,tool_call` for what the agent actually ran. |
| `--conversation <id>` | Exactly that conversation, always re-read. |

Filters combine. Dates are UTC: `2026-11-01`, `2026-11-01T09:30:00Z` or `2026-11-01T09:30:00+02:00`.

## 🔁 Run it again, and again

- **Incremental** — a re-run reads only the conversations whose last-activity stamp changed;
  every other file is left untouched.
- **Decay-safe** — stores forget (Warp keeps prompts in a ~10,000-row ring buffer). A re-read
  merges with the stored file: fresh events win, events the store has since evicted stay.
- **Guarded** — a corrupt stored file, a file whose name does not match its conversation, or a
  file of another source stops the run before anything is overwritten. `--no-merge` replaces
  instead, with a warning per file.

<details>
<summary><b>🔌 Supported agents</b></summary>

| `--source`    | Reads                                                     | One conversation is                                       |
| ------------- | --------------------------------------------------------- | --------------------------------------------------------- |
| `claude-code` | `~/.claude/projects/**/*.jsonl`                           | a session, its subagent transcripts included              |
| `hermes`      | `<HERMES_HOME>/state.db` (SQLite, read-only)              | a session, its compression continuations and delegate subagents included |
| `langfuse`    | a Langfuse project, v2 observations API (read-only)       | a Langfuse session, else a session-less trace; records the `userId` |
| `warp`        | Warp's local SQLite DB (macOS), via a read-only snapshot  | a conversation, subagents included; assistant text recovered from protobuf blobs, fields named from Warp's schema (fetched once) |
| `datadog`     | Datadog LLM Observability, export API (read-only)         | a `session_id` tag, else a session-less trace; records the user |
| `oz`          | headless `oz agent run` runs, through the `oz` CLI or saved JSON | one run, with its token usage                      |

Your agent isn't listed? [Write the next adapter](docs/ADAPTERS.md) — one `SessionReader`
(Cursor, Codex CLI, Aider…). Contributions welcome.

</details>

<details>
<summary><b>🤖 Headless Warp runs (<code>oz agent run</code>)</b></summary>

A headless `oz agent run` leaves only its shell commands in Warp's local SQLite — no prompts, no
answers. Warp's server keeps the whole run: `--source oz` reads it through the `oz` CLI
(`oz run get` for the run and its token usage, `oz run conversation get` for the conversation).
Name the runs — their ids are printed on the first lines of `oz agent run` — or point at a
directory of runs saved earlier:

```bash
agent-blackbox --source oz --oz-runs <run-id>,<run-id>
agent-blackbox --source oz --oz-dir ./oz-runs   # {"run":…,"conversation":…} per *.json
```

The run's `request_usage` (tokens per model, cache read/write, cost) lands once per conversation,
as `meta.usage` on its first event.

</details>

<details>
<summary><b>📡 Langfuse</b></summary>

For agents that run on a server and trace to [Langfuse](https://langfuse.com). Credentials come
from `LANGFUSE_HOST` (default `https://cloud.langfuse.com`), `LANGFUSE_PUBLIC_KEY` and
`LANGFUSE_SECRET_KEY` — the environment first, then `--langfuse-env <file>`, then
`~/.config/langfuse/capture.env` (dotenv lines). Keys are never printed nor written.

```bash
agent-blackbox --source langfuse --since 2026-11-01
```

</details>

<details>
<summary><b>🐶 Datadog LLM Observability</b></summary>

For agents traced to [Datadog LLM Observability](https://docs.datadoghq.com/llm_observability/)
(Claude Code's OpenTelemetry export included). Credentials come from `DD_API_KEY`,
`DD_APP_KEY` and `DD_SITE` (default `datadoghq.com`) — the environment first, then
`--datadog-env <file>`, then `~/.config/datadog/capture.env`. Keys are never printed nor written.

```bash
agent-blackbox --source datadog --since 2026-12-01
```

</details>

<details>
<summary><b>🧩 How it works</b></summary>

```mermaid
flowchart LR
    S1[(Claude Code<br/>transcripts)] --> R{{"read-only<br/>reader per source"}}
    S2[(Hermes<br/>state.db)] --> R
    S3[(Warp<br/>SQLite)] --> R
    S4[(Langfuse · Datadog · oz<br/>APIs)] --> R
    R --> U["filter by time / text<br/>order causally<br/>merge with stored file"]
    U --> O[["sessions/&lt;id&gt;.jsonl"]]
```

1. **Enumerate** — each reader lists the store's conversations with their last-activity stamp.
2. **Gather** — only the changed ones are read and mapped to one event schema.
3. **Export** — each conversation is ordered causally (a tool result never precedes its call),
   merged with its stored file and written atomically.

</details>

<details>
<summary><b>📦 Output format</b></summary>

Strict NDJSON — one header, then one event per line:

```json
{"type":"session_header","conversation_id":"7a6b0c2e-…","source":"claude-code","last_modified":"2026-12-01T18:00:31.000Z","extracted_at":"2026-12-01T18:05:00.000Z"}
{"conversation_id":"7a6b0c2e-…","seq":1,"ts":"2026-12-01T18:00:06.000Z","role":"user","kind":"query","content":"the discount should apply from 100 included…","meta":{"cwd":"/…"}}
```

`role`: `user` · `assistant` · `tool` — `kind`: `query` · `agent_message` · `command` ·
`tool_call` · `tool_result`. Full schema: [docs/REFERENCE.md](docs/REFERENCE.md#output-format).

</details>

<details>
<summary><b>🧰 The <code>capture.sh</code> wrapper</b></summary>

From a clone, `capture.sh` builds the binary on first use (and after the sources change), runs it
from your current directory and defaults `--out` to the **main git checkout's**
`.agent-blackbox/` — so an export made in a disposable git worktree outlives the worktree.
Langfuse and oz exports land in its `langfuse/` and `oz/` sub-stores.

```bash
git clone https://github.com/Amirault/agent-blackbox.git ~/tools/agent-blackbox
~/tools/agent-blackbox/capture.sh --source claude-code --since 2026-11-01
```

`AGENT_BLACKBOX_BIN` runs a prebuilt binary instead; `AGENT_BLACKBOX_CARGO_RUNNER`
(e.g. `"mise exec rust@stable --"`) runs cargo through a version manager.

</details>

<details>
<summary><b>🔒 Safety & privacy</b></summary>

- Live stores are opened **read-only** — Warp through a `VACUUM INTO` snapshot deleted afterwards,
  Hermes through one read-only transaction; Claude Code transcripts are plain files.
- Nothing is sent anywhere. The only thing written is the output directory. The `langfuse`
  source only reads your project (`GET` requests to `LANGFUSE_HOST` with your keys), the `datadog`
source your LLM Observability spans (`GET` requests to the `DD_SITE` API with your keys); the `oz`
  source only runs `oz run get` and `oz run conversation get` with your existing `oz` login.
- Exports hold your **raw prompts and tool output**: keep the output directory out of git (add
  `.agent-blackbox/` to your `.gitignore`) and review a file before sharing it.

</details>

<details>
<summary><b>⚡ Performance</b></summary>

Measured on one developer's real stores (Apple silicon laptop, release build, `/usr/bin/time -l`):

| Run | Store | Wall time | Peak memory |
| --- | --- | --- | --- |
| Claude Code, first export | 3.6 GB of transcripts → 4,737 sessions, 268,703 events | 6 s (18 s with a cold disk cache) | 2.7 GB |
| Claude Code, re-run, nothing changed | same | 0.8 s | 21 MB |
| Warp, first export | 626 MB database → 514 conversations, 93,721 events | 14 s | 2.5 GB |
| Warp, re-run, nothing changed | same | 2.4 s | 590 MB |
| Langfuse Cloud, 30 days (`--since`) | 3,805 sessions, 232,292 events | 5.4 min (network-bound) | 2.4 GB |
| Datadog EU, 15-day retention window | 870 sessions, 25,041 events | 75 s (network-bound, re-run too) | 630 MB |

A first export holds the changed conversations in memory until it writes them; later runs only
read what changed. Warp runs include SQLite's read-only `VACUUM INTO` snapshot. The release binary
is a single ~4.5 MB file, SQLite bundled.

</details>

<details>
<summary><b>📚 Docs, development & license</b></summary>

- [Reference](docs/REFERENCE.md) — every flag, exit code, mapping per source, output schema, limitations
- [Adapters](docs/ADAPTERS.md) — how sources are read, how to write one
- [Changelog](CHANGELOG.md) — coming from `agent-session-capture`? See *Migrating*.

**Warp schema (AGPL).** Warp's protobuf schemas are AGPL-3.0, so the binary does not ship them:
on the first Warp export it downloads them at a pinned revision, checks every file's SHA-256 and
caches them, to name Warp's fields (`messages.tool_call.run_shell_command.command` rather than
`5.4.2.1`). Offline, paths stay numbered ([details](docs/REFERENCE.md#schema-aware-field-paths-agent_message-events)).

```bash
cargo test                                   # fixture-based, no real session store needed
cargo clippy --all-targets -- -D warnings
```

[MIT](LICENSE) — made by [@Amirault](https://github.com/Amirault).

</details>
