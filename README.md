<div align="center">

# ✈️ agent-blackbox

### The black box of your coding agents. Every session, every source, one JSONL each.

Claude Code · Hermes · Warp (incl. headless `oz` runs) · Langfuse → one chronological, greppable JSONL per conversation.

[![CI](https://github.com/Amirault/agent-blackbox/actions/workflows/ci.yml/badge.svg)](https://github.com/Amirault/agent-blackbox/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/rust-stable-b7410e)

</div>

## What is it?

Your agents keep their sessions in different places — Claude Code in JSONL transcripts, Hermes and
Warp in SQLite, server agents in Langfuse — each with its own shape, and some of them forget.
agent-blackbox reads every one of them, read-only, and exports **each conversation as one
chronological JSONL file** with the same event schema whatever the source: every prompt, answer,
tool call and tool result, subagents included.

Then narrow it down: a time range, a text the session mentions, or one conversation.

## ⚡ In 60 seconds

**0 · Install once** ([Rust](https://rustup.rs) toolchain, for `cargo`)

```bash
git clone https://github.com/Amirault/agent-blackbox.git ~/tools/agent-blackbox
cd ~/tools/agent-blackbox && cargo build --release   # optional: capture.sh builds it on first use
```

**1 · Export** — from your project folder, naming the agent you used:

```bash
~/tools/agent-blackbox/capture.sh --source claude-code
# wrote .agent-captures/sessions/<conversation-id>.jsonl (N events)
# …
# 87 sessions: 3 written, 84 unchanged, 0 untouched
```

`--source` is `claude-code`, `hermes`, `warp`, `langfuse` or `oz` (headless Warp runs, see below).

**2 · Narrow it down**

```bash
capture.sh --source warp --since 2026-11-01 --until 2026-11-30      # one month
capture.sh --source claude-code --grep "checkout bug"               # sessions that mention it
capture.sh --source hermes --conversation <cid>                     # exactly one
```

**3 · Read it** — it's plain JSONL:

```bash
jq -r 'select(.kind=="query") | "\(.ts)  \(.content)"' .agent-captures/sessions/<cid>.jsonl
```

## 🎛️ Filters

| Flag | Keeps |
| --- | --- |
| `--since <ISO-8601>` | Conversations whose last activity is at/after it. |
| `--until <ISO-8601>` | Conversations whose last activity is at/before it; a bare date includes that whole day. |
| `--grep <text>` | Conversations with an event whose content contains the text, ignoring case. |
| `--conversation <cid>` | Exactly that conversation, always re-read. |

Filters combine. The run is **incremental**: a re-run reads only the conversations whose
last-activity stamp changed and leaves every other file untouched (an unchanged one is matched
against its stored file for `--grep`). It is **decay-safe**: a re-read merges with the stored file,
so events the store has since evicted stay recoverable; `--no-merge` replaces instead.
Full reference: [docs/REFERENCE.md](docs/REFERENCE.md).

<details>
<summary><b>🔌 Supported agents (adapters)</b></summary>

| `--source`    | Reads                                                    | Highlights                                                  |
| ------------- | -------------------------------------------------------- | ----------------------------------------------------------- |
| `claude-code` | `~/.claude/projects/**/*.jsonl`                          | Subagent transcripts join their parent session.             |
| `hermes`      | `<HERMES_HOME>/state.db` (SQLite, read-only)             | Compression continuations and delegate subagents followed.  |
| `langfuse`    | A Langfuse project, v2 observations API (read-only)      | Sessions of agents that trace to Langfuse, e.g. on a server; records the `userId`. |
| `warp`        | Warp's local SQLite DB (macOS), via a read-only snapshot | Recovers assistant text from protobuf blobs, schema-less.   |
| `oz`          | Headless `oz agent run` runs, from Warp's server via `oz` | Full conversation + token usage; given run ids or saved JSON. |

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
~/tools/agent-blackbox/capture.sh --source oz --oz-runs <run-id>,<run-id>
~/tools/agent-blackbox/capture.sh --source oz --oz-dir ./oz-runs   # {"run":…,"conversation":…} per *.json
```

The run's `request_usage` (tokens per model, cache read/write, cost) lands once per conversation,
as `meta.usage` on its first event.

</details>

<details>
<summary><b>🧩 How it works</b></summary>

```mermaid
flowchart LR
    S1[(Claude Code<br/>transcripts)] --> R{{"read-only<br/>SessionReader<br/>per source"}}
    S2[(Hermes<br/>state.db)] --> R
    S3[(Warp<br/>SQLite)] --> R
    S4[(Langfuse / oz<br/>APIs)] --> R
    R --> U["filter by time / text<br/>order causally<br/>merge with stored file"]
    U --> O[["sessions/&lt;cid&gt;.jsonl"]]
```

1. **Enumerate** — each adapter lists the store's conversations with their last-activity stamp.
2. **Gather** — only the changed ones are read and mapped to one event schema.
3. **Export** — each conversation is ordered causally, merged with its stored file, written atomically.

</details>

<details>
<summary><b>📦 Output format</b></summary>

Strict NDJSON — one header, then one event per line:

```json
{"type":"session_header","conversation_id":"…","source":"claude-code","last_modified":"…","extracted_at":"…"}
{"conversation_id":"…","seq":1,"ts":"2026-06-30T10:10:00.000Z","role":"user","kind":"query","content":"fix the login redirect","meta":{"cwd":"/…"}}
```

`role`: `user` · `assistant` · `tool` — `kind`: `query` · `agent_message` · `command` ·
`tool_call` · `tool_result`. Full schema: [docs/REFERENCE.md](docs/REFERENCE.md#output-format).

</details>

<details>
<summary><b>🛟 Session stores forget — export often</b></summary>

Warp keeps prompts in a ~10,000-row ring buffer. Re-running the export is **decay-safe**: fresh
events win, events already in `.agent-captures/sessions/<cid>.jsonl` fill the gaps. Export at the
end of a session and the history stays recoverable after the runtime has moved on. Exports made
from a disposable git worktree land in the **main checkout's** `.agent-captures/`, so they outlive
the worktree.

</details>

<details>
<summary><b>🔒 Safety & privacy</b></summary>

- Live stores are opened **read-only** — Warp through a `VACUUM INTO` snapshot deleted afterwards,
  Hermes through one read-only transaction; Claude Code transcripts are plain files.
- Nothing is sent anywhere. The only thing written is `.agent-captures/sessions/`. The
  `langfuse` source only reads your project (`GET` requests to `LANGFUSE_HOST` with your keys,
  taken from `LANGFUSE_*` or `~/.config/langfuse/capture.env`, never printed).
- Exports hold your **raw prompts and tool output**: add `.agent-captures/` to your project's
  `.gitignore` and review a file before sharing it.
- The `oz` source only reads: it runs `oz run get` and `oz run conversation get` with your
  existing `oz` login, never anything that changes a run.

</details>

<details>
<summary><b>📚 Docs, development & license</b></summary>

- [Adapters](docs/ADAPTERS.md) — how sources are read, how to write one
- [Reference](docs/REFERENCE.md) — CLI flags, exit codes, output schema, limitations

**Warp schema (AGPL).** The Warp protobuf schemas are not vendored. Without them Warp assistant
text is still recovered, with numbered field paths; run `cargo run --example gen-schema-lookup`
to download them and get readable paths, then rebuild ([details](docs/REFERENCE.md#develop)).

```bash
cargo test                                   # fixture-based, no real session store needed
cargo clippy --all-targets -- -D warnings
cargo install --locked --path .              # the raw agent-blackbox binary on your PATH
```

[MIT](LICENSE) — made by [@Amirault](https://github.com/Amirault).

</details>
