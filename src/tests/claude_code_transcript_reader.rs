//! Port of `claudeCodeTranscriptReader.test.ts` (in-process cases; the CLI case
//! lives in `tests/claude_code_transcript_reader_cli.rs`).

use super::fixtures::TempDir;
use super::session_export::{export, session_events};
use crate::adapters::claude_code::transcript_reader::ClaudeCodeTranscriptReader;
use crate::domain::models::{SessionRunSummary, SkippedRow, Source};
use crate::js::{Object, Value};
use std::fmt::Write as _;

fn obj(pairs: Vec<(&str, Value)>) -> Object {
    let mut object = Object::new();
    for (key, value) in pairs {
        object.insert(key, value);
    }
    object
}

fn s(text: &str) -> Value {
    Value::from(text)
}

fn arr(items: Vec<Object>) -> Value {
    Value::from(items.into_iter().map(Value::from).collect::<Vec<_>>())
}

fn write_lines(path: &std::path::Path, entries: &[Object]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let body: String = entries.iter().fold(String::new(), |mut body, e| {
        let _ = writeln!(body, "{}", e.to_json());
        body
    });
    std::fs::write(path, body).expect("write transcript");
}

fn write_transcript(root: &str, session_id: &str, entries: &[Object]) {
    let path = std::path::Path::new(root)
        .join("-Users-dev-acme-app")
        .join(format!("{session_id}.jsonl"));
    write_lines(&path, entries);
}

fn write_subagent_transcript(root: &str, session_id: &str, agent_id: &str, entries: &[Object]) {
    let path = std::path::Path::new(root)
        .join("-Users-dev-acme-app")
        .join(session_id)
        .join("subagents")
        .join(format!("agent-{agent_id}.jsonl"));
    write_lines(&path, entries);
}

fn subagent_entry(agent_id: &str, mut entry: Object) -> Object {
    entry.insert("agentId", agent_id);
    entry.insert("isSidechain", true);
    entry
}

fn user_entry(session_id: &str, uuid: &str, timestamp: &str, content: Value) -> Object {
    obj(vec![
        ("type", s("user")),
        ("uuid", s(uuid)),
        ("parentUuid", Value::Null),
        ("sessionId", s(session_id)),
        ("cwd", s("/Users/dev/acme/app")),
        ("gitBranch", s("main")),
        ("version", s("2.1.202")),
        (
            "message",
            Value::from(obj(vec![("role", s("user")), ("content", content)])),
        ),
        ("timestamp", s(timestamp)),
    ])
}

fn assistant_entry(session_id: &str, uuid: &str, timestamp: &str, content: Vec<Object>) -> Object {
    obj(vec![
        ("type", s("assistant")),
        ("uuid", s(uuid)),
        ("parentUuid", Value::Null),
        ("sessionId", s(session_id)),
        ("cwd", s("/Users/dev/acme/app")),
        ("gitBranch", s("main")),
        ("version", s("2.1.202")),
        (
            "message",
            Value::from(obj(vec![
                ("id", s(&format!("msg_{uuid}"))),
                ("type", s("message")),
                ("role", s("assistant")),
                ("model", s("claude-sonnet-4-5-20250929")),
                ("content", arr(content)),
                (
                    "usage",
                    Value::from(obj(vec![
                        ("input_tokens", Value::from(42usize)),
                        ("output_tokens", Value::from(7usize)),
                    ])),
                ),
            ])),
        ),
        ("timestamp", s(timestamp)),
    ])
}

fn tool_result_entry(session_id: &str, uuid: &str, timestamp: &str, tool_use_id: &str, content: &str) -> Object {
    user_entry(
        session_id,
        uuid,
        timestamp,
        arr(vec![obj(vec![
            ("type", s("tool_result")),
            ("tool_use_id", s(tool_use_id)),
            ("content", s(content)),
        ])]),
    )
}

fn text_block(text: &str) -> Object {
    obj(vec![("type", s("text")), ("text", s(text))])
}

fn tool_use(id: &str, name: &str, input: Object) -> Object {
    obj(vec![
        ("type", s("tool_use")),
        ("id", s(id)),
        ("name", s(name)),
        ("input", Value::from(input)),
    ])
}

fn bash(id: &str, command: &str) -> Object {
    tool_use(id, "Bash", obj(vec![("command", s(command))]))
}

struct Env {
    _tmp: TempDir,
    claude_root: String,
    out_dir: String,
}

fn env() -> Env {
    let tmp = TempDir::new("wa-claude-");
    let claude_root = tmp.join(".claude/projects");
    let out_dir = tmp.join("out");
    Env {
        _tmp: tmp,
        claude_root,
        out_dir,
    }
}

fn extract(claude_root: &str, out_dir: &str) -> SessionRunSummary {
    export(
        &ClaudeCodeTranscriptReader::new(Some(claude_root.to_string())),
        out_dir,
        Source::ClaudeCode,
    )
}

fn written_ids(summary: &SessionRunSummary) -> Vec<&str> {
    summary.written.iter().map(|w| w.conversation_id.as_str()).collect()
}

/// `expect(events).toContainEqual(expect.objectContaining({...fields, meta: objectContaining(meta)}))`.
fn contains_event(events: &[Object], fields: &[(&str, &str)], meta: &[(&str, &str)]) -> bool {
    events.iter().any(|event| {
        fields.iter().all(|(k, v)| event.get_str(k) == Some(*v))
            && (meta.is_empty()
                || event
                    .get("meta")
                    .and_then(Value::as_object)
                    .is_some_and(|m| meta.iter().all(|(k, v)| m.get_str(k) == Some(*v))))
    })
}

fn reasons(rows: &[SkippedRow]) -> Vec<&str> {
    rows.iter().map(|r| r.reason.as_str()).collect()
}

#[test]
fn each_transcript_becomes_one_session_with_claude_events_preserved() {
    // Given — three Claude Code sessions: prompts, assistant text, Bash calls and their results.
    let Env {
        _tmp,
        claude_root,
        out_dir,
    } = env();
    write_transcript(
        &claude_root,
        "session-specify",
        &[
            user_entry(
                "session-specify",
                "u1",
                "2026-06-30T09:00:00.000Z",
                s("please specify the multiquote limit"),
            ),
            assistant_entry(
                "session-specify",
                "a1",
                "2026-06-30T09:00:01.000Z",
                vec![text_block("I will write the spec.")],
            ),
        ],
    );
    write_transcript(
        &claude_root,
        "session-implement",
        &[
            user_entry(
                "session-implement",
                "u2",
                "2026-06-30T10:00:00.000Z",
                s("implement the multiquote limit"),
            ),
            assistant_entry(
                "session-implement",
                "a2",
                "2026-06-30T10:00:01.000Z",
                vec![bash("toolu_lint", "npm run lint"), bash("toolu_test", "npm test")],
            ),
            tool_result_entry(
                "session-implement",
                "r2",
                "2026-06-30T10:00:02.000Z",
                "toolu_test",
                "all tests passed",
            ),
        ],
    );

    // When
    let summary = extract(&claude_root, &out_dir);

    // Then
    let mut written = written_ids(&summary);
    written.sort_unstable();
    assert_eq!(written, vec!["session-implement", "session-specify"]);
    assert_eq!(summary.skipped_rows, vec![]);

    let specify = session_events(&out_dir, "session-specify");
    assert!(contains_event(
        &specify,
        &[
            ("conversation_id", "session-specify"),
            ("role", "user"),
            ("kind", "query"),
            ("content", "please specify the multiquote limit"),
        ],
        &[("cwd", "/Users/dev/acme/app"), ("git_branch", "main")],
    ));

    let events = session_events(&out_dir, "session-implement");
    let seqs: Vec<f64> = events
        .iter()
        .map(|e| e.get("seq").and_then(Value::as_f64).expect("seq"))
        .collect();
    let expected_seqs: Vec<f64> = (1..=events.len())
        .map(|i| u32::try_from(i).map(f64::from).expect("small seq"))
        .collect();
    assert_eq!(seqs, expected_seqs);
    let ts: Vec<&str> = events.iter().map(|e| e.get_str("ts").expect("ts")).collect();
    let mut sorted_ts = ts.clone();
    sorted_ts.sort_unstable();
    assert_eq!(ts, sorted_ts);
    assert!(contains_event(
        &events,
        &[
            ("conversation_id", "session-implement"),
            ("role", "assistant"),
            ("kind", "tool_call"),
            ("content", "npm test"),
        ],
        &[("tool", "Bash"), ("tool_call_id", "toolu_test")],
    ));
    assert!(contains_event(
        &events,
        &[
            ("conversation_id", "session-implement"),
            ("role", "tool"),
            ("kind", "tool_result"),
            ("content", "all tests passed"),
        ],
        &[("tool_call_id", "toolu_test")],
    ));
}

#[test]
fn timestamp_less_metadata_records_are_not_skipped_only_message_records_without_timestamp_are() {
    // Given — Claude Code appends session metadata (custom-title, last-prompt,
    // file-history-snapshot, …) without a timestamp; they are not events.
    let Env {
        _tmp,
        claude_root,
        out_dir,
    } = env();
    let session_id = "session-metadata";
    let mut timestamp_less_prompt = user_entry(session_id, "u2", "unused", s("a prompt with no timestamp"));
    timestamp_less_prompt.remove("timestamp"); // `timestamp: undefined` is dropped by JSON.stringify
    write_transcript(
        &claude_root,
        session_id,
        &[
            assistant_entry(
                session_id,
                "a1",
                "2026-06-30T09:00:00.000Z",
                vec![bash("toolu_spec", "ls")],
            ),
            obj(vec![
                ("type", s("custom-title")),
                ("sessionId", s(session_id)),
                ("customTitle", s("Specify multiquote limit")),
            ]),
            obj(vec![
                ("type", s("last-prompt")),
                ("sessionId", s(session_id)),
                ("lastPrompt", s("/specify multiquote")),
            ]),
            obj(vec![
                ("type", s("file-history-snapshot")),
                ("messageId", s("m1")),
                ("snapshot", Value::from(Object::new())),
                ("isSnapshotUpdate", Value::from(false)),
            ]),
            timestamp_less_prompt,
        ],
    );

    // When
    let summary = extract(&claude_root, &out_dir);

    // Then
    assert_eq!(written_ids(&summary), vec![session_id]);
    assert_eq!(reasons(&summary.skipped_rows), vec!["missing timestamp"]);
}

#[test]
fn a_subagent_transcript_joins_its_parent_session() {
    // Given — a session delegating a refactoring pass to a subagent.
    let Env {
        _tmp,
        claude_root,
        out_dir,
    } = env();
    let session_id = "session-manual-implement";
    write_transcript(
        &claude_root,
        session_id,
        &[assistant_entry(
            session_id,
            "a1",
            "2026-06-30T10:00:00.000Z",
            vec![bash("toolu_impl", "npm test")],
        )],
    );
    write_subagent_transcript(
        &claude_root,
        session_id,
        "refactor",
        &[subagent_entry(
            "refactor",
            assistant_entry(
                session_id,
                "a2",
                "2026-06-30T10:30:00.000Z",
                vec![text_block("Refactoring pass done.")],
            ),
        )],
    );

    // When
    let summary = extract(&claude_root, &out_dir);

    // Then
    assert_eq!(written_ids(&summary), vec![session_id]);
    assert!(contains_event(
        &session_events(&out_dir, session_id),
        &[("conversation_id", session_id), ("content", "Refactoring pass done."),],
        &[],
    ));
}
