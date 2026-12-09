# Adapters

An adapter turns one agent runtime's session store into the common session format.

| Source        | Store read                                             | One conversation is                                     |
| ------------- | ------------------------------------------------------ | ------------------------------------------------------- |
| `claude-code` | `~/.claude/projects/**/<session>.jsonl`                | a `sessionId`, its `subagents/` transcripts included    |
| `hermes`      | `<HERMES_HOME>/state.db` (read-only, one read txn)     | a lineage root + continuations and delegate subagents   |
| `langfuse`    | a Langfuse project, v2 observations API (read-only)    | a `sessionId`, else a session-less `traceId`            |
| `warp`        | Warp's SQLite DB (`VACUUM INTO` snapshot, read-only)   | a `conversation_id`, subagent tasks and blocks included |
| `datadog`     | Datadog LLM Observability, export API (read-only)      | a `session_id` tag, else a session-less `trace_id`      |
| `oz`          | headless `oz agent run` runs: `oz run get` + `oz run conversation get` (or saved JSON) | one run's conversation |

Event mapping per source is documented in [REFERENCE.md](REFERENCE.md#what-it-does).

## Writing a new adapter

The use case ([`src/usecases/extract_sessions.rs`](../src/usecases/extract_sessions.rs)) depends
on one source port, defined in [`src/domain/ports.rs`](../src/domain/ports.rs):

```rust
pub trait SessionReader {
    // enumerated conversations + events of the changed ones
    fn read_sessions(&self, options: &ReadSessionsOptions) -> Result<SessionsRead, ReadError>;
}
```

To add a runtime (Cursor, Aider, Codex CLI, …), implement it in
`src/adapters/<name>/`:

1. **Enumerate every conversation** with its last-activity stamp
   (`SessionInfo: { conversation_id, last_modified }`), keeping those
   `options.admits_activity(stamp)` accepts (`--since` / `--until`) and the
   `--conversation` pick. Prefer a *durable* table — one that does not evict old
   rows (Warp uses `agent_conversations` + `agent_tasks`, not
   `ai_queries`/`blocks`). `last_modified: None` means "no durable stamp" and
   forces a re-read on every run — return a stamp if the store has one.
2. **Skip unchanged conversations**: when a stored header's `last_modified`
   equals the fresh stamp (raw string equality — the stamp's representation must
   never change), do not gather it. `should_gather` in
   [`domain/skip_unchanged.rs`](../src/domain/skip_unchanged.rs) implements the rule.
3. **Gather events for the rest**, inside one snapshot for the whole run:
   `EventDraft`s with `role` (`user|assistant|tool`), `kind`
   (`query|agent_message|command|tool_call|tool_result`), `ts`, `content` and a
   `meta` bag, keeping the conversation's original message order. Report skipped
   rows as `SkippedRow`s, never silently.
4. **Open the store read-only.** Never write to a live session store. A remote
   source (see [`langfuse/conversation_reader.rs`](../src/adapters/langfuse/conversation_reader.rs))
   takes its client by injection, so tests never touch the network, and raises
   `ReadError::SourceAccess` (exit 1) or `ReadError::SourceConfiguration` (exit 2)
   from [`domain/source_errors.rs`](../src/domain/source_errors.rs) when it cannot be read.
5. **Wire it** into `reader_for` in [`src/cli/mod.rs`](../src/cli/mod.rs), and add it to
   `Source` in [`src/domain/models.rs`](../src/domain/models.rs).
6. **Test it with a fixture store** (see `src/tests/claude_code_session_reader.rs`
   for the pattern): Given/When/Then, no real user data.

Everything else — filtering by `--grep`, causal ordering, scanning stored files,
guards, decay-safe merging, atomic writes, reporting — is owned by the use case,
which reaches the files through the `SessionStore` port.
