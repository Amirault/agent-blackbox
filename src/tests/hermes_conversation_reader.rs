//! Port of `hermesConversationReader.test.ts` (in-process cases; the CLI cases
//! live in `tests/hermes_conversation_reader_cli.rs`).

use rusqlite::Connection;

use super::fixtures::TempDir;
use super::hermes_fixture::{
    MessageOptions, SessionOptions, calls, command_args, create_hermes_db, insert_message, seed_session, seed_text,
    seed_tool_calls, tool_call,
};
use super::session_export::session_events;
use crate::adapters::hermes::conversation_reader::HermesConversationReader;
use crate::adapters::jsonl::session_store::JsonlSessionStore;
use crate::domain::models::{SessionRunSummary, Source};
use crate::domain::source_errors::ReadError;
use crate::js::{Object, Value};
use crate::usecases::extract_sessions::{ExtractSessionsOptions, extract_sessions};

struct Fixture {
    _temp: TempDir,
    db_path: String,
    out_dir: String,
}

fn fixture() -> Fixture {
    let temp = TempDir::new("capture-hermes-test-");
    let db_path = temp.join("state.db");
    let out_dir = temp.join("out");
    Fixture {
        _temp: temp,
        db_path,
        out_dir,
    }
}

fn extract(f: &Fixture) -> Result<SessionRunSummary, ReadError> {
    extract_sessions(
        &HermesConversationReader::new(Some(f.db_path.clone())),
        &JsonlSessionStore::new(&f.out_dir),
        ExtractSessionsOptions {
            source: Source::Hermes,
            since: None,
            until: None,
            conversation: None,
            grep: None,
            grep_kinds: Vec::new(),
            no_merge: false,
            extracted_at: "2026-12-01T09:30:00.000Z".to_string(),
        },
    )
}

fn content(event: &Object) -> &str {
    event.get_str("content").unwrap_or_default()
}

fn meta(event: &Object) -> &Object {
    event.get("meta").and_then(Value::as_object).expect("meta object")
}

#[test]
fn given_parallel_and_malformed_tool_calls_when_extracting_should_keep_valid_events_and_report_skips() {
    // Given
    let f = fixture();
    let db = create_hermes_db(&f.db_path, "delete");
    seed_session(&db, "tool-session", SessionOptions::default());
    seed_tool_calls(
        &db,
        "tool-session",
        1_784_000_000.0,
        &calls(&[
            tool_call("terminal-call", "terminal", &command_args("ls")),
            r#"{"id":"invalid-sibling","type":"function","function":{"name":42,"arguments":"{}"}}"#.to_string(),
            tool_call("read-call", "read_file", r#"{"path":"README.md"}"#),
            tool_call("search-call", "search_files", r#"{"pattern":"Hermes"}"#),
        ]),
        Some("I will inspect both sources."),
    );
    seed_tool_calls(
        &db,
        "tool-session",
        1_784_000_001.0,
        "{not-json",
        Some("Text survives malformed calls."),
    );
    insert_message(
        &db,
        MessageOptions {
            content: Some("README contents"),
            tool_call_id: Some("read-call"),
            tool_name: Some("read_file"),
            ..MessageOptions::new("tool-session", "tool", 1_784_000_002.0)
        },
    );
    drop(db);

    // When
    let summary = extract(&f).expect("extract");

    // Then
    let events = session_events(&f.out_dir, "tool-session");
    let role_kinds: Vec<(&str, &str)> = events
        .iter()
        .map(|event| {
            (
                event.get_str("role").unwrap_or_default(),
                event.get_str("kind").unwrap_or_default(),
            )
        })
        .collect();
    for expected in [
        ("assistant", "agent_message"),
        ("assistant", "tool_call"),
        ("tool", "tool_result"),
    ] {
        assert!(role_kinds.contains(&expected), "missing {expected:?} in {role_kinds:?}");
    }
    let tool_call_ids: Vec<&str> = events
        .iter()
        .filter(|event| event.get_str("kind") == Some("tool_call"))
        .filter_map(|event| meta(event).get_str("tool_call_id"))
        .collect();
    for expected in ["terminal-call", "read-call", "search-call"] {
        assert!(
            tool_call_ids.contains(&expected),
            "missing {expected} in {tool_call_ids:?}"
        );
    }
    assert!(
        events
            .iter()
            .any(|event| content(event) == "Text survives malformed calls.")
    );
    assert_eq!(summary.skipped_rows.len(), 2);
}

#[test]
fn given_active_compacted_and_parallel_hermes_messages_when_extracting_should_preserve_history_and_identifiers() {
    // Given
    let f = fixture();
    let db = create_hermes_db(&f.db_path, "delete");
    seed_session(&db, "history-session", SessionOptions::default());
    insert_message(
        &db,
        MessageOptions {
            content: Some("inactive original"),
            active: 0,
            compacted: 1,
            ..MessageOptions::new("history-session", "user", 1_784_000_001.0)
        },
    );
    insert_message(
        &db,
        MessageOptions {
            content: Some("active summary"),
            active: 1,
            compacted: 0,
            ..MessageOptions::new("history-session", "user", 1_784_000_002.0)
        },
    );
    drop(db);

    // When
    extract(&f).expect("extract");

    // Then
    let events = session_events(&f.out_dir, "history-session");
    let original = meta(
        events
            .iter()
            .find(|e| content(e) == "inactive original")
            .expect("original"),
    );
    let summary = meta(events.iter().find(|e| content(e) == "active summary").expect("summary"));
    assert_eq!(original.get("active"), Some(&Value::Number(0.0)));
    assert_eq!(original.get("compacted"), Some(&Value::Number(1.0)));
    assert_eq!(original.get_str("session_source"), Some("cli"));
    assert_eq!(summary.get("active"), Some(&Value::Number(1.0)));
    assert_eq!(summary.get("compacted"), Some(&Value::Number(0.0)));
    assert_eq!(summary.get_str("session_source"), Some("cli"));
    assert!(matches!(original.get("message_id"), Some(Value::Number(_))));
}

#[test]
fn given_a_clock_regression_within_one_conversation_when_extracting_should_keep_tool_call_before_result() {
    // Given
    let f = fixture();
    let db = create_hermes_db(&f.db_path, "delete");
    seed_session(&db, "clock-session", SessionOptions::default());
    seed_tool_calls(
        &db,
        "clock-session",
        1_784_000_020.0,
        &calls(&[tool_call("clock-call", "read_file", r#"{"path":"README.md"}"#)]),
        None,
    );
    insert_message(
        &db,
        MessageOptions {
            content: Some("clock-result"),
            tool_call_id: Some("clock-call"),
            tool_name: Some("read_file"),
            ..MessageOptions::new("clock-session", "tool", 1_784_000_010.0)
        },
    );
    drop(db);

    // When
    extract(&f).expect("extract");

    // Then
    let events = session_events(&f.out_dir, "clock-session");
    let kinds: Vec<&str> = events
        .iter()
        .filter(|event| meta(event).get_str("tool_call_id") == Some("clock-call"))
        .filter_map(|event| event.get_str("kind"))
        .collect();
    assert_eq!(kinds, vec!["tool_call", "tool_result"]);
}

#[test]
fn given_committed_wal_frames_when_reading_the_live_db_should_see_them_without_writing() {
    // Given
    let f = fixture();
    let writer = create_hermes_db(&f.db_path, "wal");
    writer
        .pragma_update(None, "wal_autocheckpoint", 0)
        .expect("autocheckpoint");
    writer
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("checkpoint");
    seed_session(&writer, "wal-session", SessionOptions::default());
    seed_text(&writer, "wal-session", "committed in WAL", 1_784_000_001.0);

    // When
    extract(&f).expect("extract");

    // Then
    assert!(
        session_events(&f.out_dir, "wal-session")
            .iter()
            .any(|event| content(event) == "committed in WAL")
    );
    let query_only: i64 = writer
        .query_row("PRAGMA query_only", [], |row| row.get(0))
        .expect("query_only");
    assert_eq!(query_only, 0);
    drop(writer);
}

fn assert_incompatible_db_names_path_and_schema(sql: &str, expected: &str) {
    // Given
    let f = fixture();
    let db = Connection::open(&f.db_path).expect("open");
    db.execute_batch(sql).expect("schema");
    drop(db);

    // When / Then
    let first = extract(&f).expect_err("first extraction fails");
    assert!(first.message().contains(&f.db_path), "{}", first.message());
    let second = extract(&f).expect_err("second extraction fails");
    assert!(second.message().contains(expected), "{}", second.message());
}

#[test]
fn given_an_incompatible_db_with_missing_sessions_table_when_extracting_should_name_path_and_schema() {
    assert_incompatible_db_names_path_and_schema("CREATE TABLE messages (id INTEGER)", "table sessions");
}

#[test]
fn given_an_incompatible_db_with_missing_messages_tool_calls_column_when_extracting_should_name_path_and_schema() {
    assert_incompatible_db_names_path_and_schema(
        "CREATE TABLE sessions (id TEXT, source TEXT, parent_session_id TEXT); CREATE TABLE messages (id INTEGER, session_id TEXT, role TEXT, content TEXT, timestamp REAL)",
        "messages.tool_calls",
    );
}
