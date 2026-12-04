//! Port of `sessionsEndToEnd.test.ts`: the real CLI exporting Warp sessions.
//!
//! Test code may assert, as the strict Rust standard allows for tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::indexing_slicing,
    clippy::string_slice
)]

use agent_blackbox::{adapters, domain, js};
mod common;
#[path = "../src/tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::path::Path;

use common::{CliResult, run_cli};
use fixtures::TempDir;
use fixtures::fixture_db::{
    BlockSeed, QuerySeed, create_fixture, seed_block, seed_conversation, seed_query, seed_task,
};
use fixtures::protobuf::encode_string;
use js::Object;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// c1: conversation + query + block + task; c2: conversation + query; c3: tasks only.
fn seed_three_conversations(db: &rusqlite::Connection) {
    seed_conversation(db, "c1", Some("2026-06-30 10:00:00.000000"));
    seed_query(
        db,
        QuerySeed {
            conversation_id: "c1",
            start_ts: "2026-06-30 10:10:00.000000",
            text: "fix the login",
            ..QuerySeed::default()
        },
    );
    seed_block(
        db,
        BlockSeed {
            conversation_id: "c1",
            start_ts: "2026-06-30 10:20:00.000000",
            command: Some("npm test"),
            ..BlockSeed::default()
        },
    );
    seed_task(
        db,
        "c1",
        &encode_string(1, "task message"),
        None,
        Some("2026-06-30 10:30:00.000000"),
    );
    seed_conversation(db, "c2", Some("2026-07-01 09:00:00.000000"));
    seed_query(
        db,
        QuerySeed {
            conversation_id: "c2",
            start_ts: "2026-07-01 09:10:00.000000",
            text: "second session",
            ..QuerySeed::default()
        },
    );
    seed_task(
        db,
        "c3",
        &encode_string(1, "task only"),
        None,
        Some("2026-07-02 08:00:00.000000"),
    );
}

/// The per-test setup (`beforeEach`): a seeded fixture DB and an output dir.
struct Setup {
    tmp: TempDir,
    db_path: String,
    out_dir: String,
}

impl Setup {
    fn new() -> Self {
        let tmp = TempDir::new("wa-923-");
        let db_path = tmp.join("warp.sqlite");
        let out_dir = tmp.join("out");
        let db = create_fixture(&db_path, false);
        seed_three_conversations(&db);
        drop(db);
        Self { tmp, db_path, out_dir }
    }

    fn run_cli(&self, args: &[&str]) -> CliResult {
        run_cli(args, ROOT, &[("HOME", &self.tmp.path())])
    }

    fn export_args(&self) -> Vec<&str> {
        vec!["--source", "warp", "--db-path", &self.db_path, "--out", &self.out_dir]
    }

    fn sessions_dir(&self) -> String {
        format!("{}/sessions", self.out_dir)
    }
}

fn sorted_dir(dir: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// --- §9.23 end-to-end export (CLI -> snapshot adapter -> use-case -> sink) ---

#[test]
fn sessions_run_twice_writes_files_then_reports_everything_unchanged() {
    // Given
    let s = Setup::new();

    // When — first run
    let first = s.run_cli(&s.export_args());

    // Then — three files under out/sessions/ plus the tally report
    assert_eq!(first.exit_code, 0, "{}", first.stderr);
    let sessions_dir = s.sessions_dir();
    assert_eq!(sorted_dir(&sessions_dir), vec!["c1.jsonl", "c2.jsonl", "c3.jsonl"]);
    assert!(
        first.stdout.contains(&format!("wrote {sessions_dir}/c1.jsonl")),
        "{}",
        first.stdout
    );
    assert!(first.stdout.contains(&format!("wrote {sessions_dir}/c2.jsonl")));
    assert!(first.stdout.contains(&format!("wrote {sessions_dir}/c3.jsonl")));
    assert!(first.stdout.contains("3 sessions: 3 written, 0 unchanged, 0 untouched"));

    // strict NDJSON: trailing newline, every physical line parses
    let raw = fs::read_to_string(format!("{sessions_dir}/c1.jsonl")).expect("read");
    assert!(raw.ends_with('\n'));
    let mut lines: Vec<&str> = raw.split('\n').collect();
    lines.pop();
    let parsed: Vec<Object> = lines
        .iter()
        .map(|l| {
            js::json::parse(l)
                .expect("valid JSON")
                .as_object()
                .expect("object")
                .clone()
        })
        .collect();
    for line in &lines {
        assert!(!line.contains('\n'));
    }

    // line 1 is the session_header; events are bare session events
    assert_eq!(parsed[0].get_str("type"), Some("session_header"));
    assert_eq!(parsed[0].get_str("conversation_id"), Some("c1"));
    let events = &parsed[1..];
    let kinds: Vec<&str> = events.iter().map(|e| e.get_str("kind").expect("kind")).collect();
    assert_eq!(kinds, vec!["query", "command", "agent_message"]);
    for e in events {
        assert!(!e.contains_key("capture_id"));
        assert!(!e.contains_key("label"));
    }
    let ts: Vec<&str> = events.iter().map(|e| e.get_str("ts").expect("ts")).collect();
    let mut sorted = ts.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ts);

    // When — second run, nothing changed
    let second = s.run_cli(&s.export_args());

    // Then — everything skipped as unchanged, exit 0, no wrote lines
    assert_eq!(second.exit_code, 0);
    assert_eq!(second.stdout, "3 sessions: 0 written, 3 unchanged, 0 untouched\n");
}

#[test]
fn since_cutoff_between_conversations_writes_only_sessions_at_or_after_it() {
    // Given
    let s = Setup::new();

    // When — cutoff after c1's last activity, before c2/c3
    let mut args = s.export_args();
    args.extend(["--since", "2026-07-01"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(sorted_dir(&s.sessions_dir()), vec!["c2.jsonl", "c3.jsonl"]);
    assert!(
        result
            .stdout
            .contains("2 sessions: 2 written, 0 unchanged, 0 untouched")
    );
}

#[test]
fn since_cutoff_no_conversation_reaches_exits_1_and_writes_nothing() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--since", "2100-01-01"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 1);
    assert!(result.stderr.contains("no sessions enumerated"), "{}", result.stderr);
    assert!(
        result.stderr.contains("--since 2100-01-01 too recent"),
        "{}",
        result.stderr
    );
    assert!(!Path::new(&s.sessions_dir()).exists());
    assert!(!Path::new(&s.out_dir).exists());
}

#[test]
fn since_and_until_write_only_sessions_inside_the_range() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--until", "2026-06-30"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(sorted_dir(&s.sessions_dir()), vec!["c1.jsonl"]);
}

#[test]
fn unparseable_until_exits_2_before_any_io() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--until", "last-week"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 2);
    assert!(
        result
            .stderr
            .contains("error: --until \"last-week\" is not a parseable ISO-8601 date or datetime"),
        "{}",
        result.stderr
    );
    assert!(!Path::new(&s.out_dir).exists());
}

#[test]
fn grep_writes_only_matching_sessions() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--grep", "second session"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(sorted_dir(&s.sessions_dir()), vec!["c2.jsonl"]);
    assert!(
        result.stdout.contains("2 not matching --grep \"second session\""),
        "{}",
        result.stdout
    );
}

#[test]
fn empty_grep_exits_2_before_any_io() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--grep", ""]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 2);
    assert!(
        result.stderr.contains("error: --grep needs a non-empty text"),
        "{}",
        result.stderr
    );
    assert!(!Path::new(&s.out_dir).exists());
}

#[test]
fn help_prints_the_usage_on_stdout() {
    // Given
    let s = Setup::new();

    // When
    let result = s.run_cli(&["--help"]);

    // Then
    assert_eq!(result.exit_code, 0);
    assert!(result.stdout.starts_with("usage: agent-blackbox"), "{}", result.stdout);
}

#[test]
fn a_flag_removed_in_0_3_names_its_replacement() {
    // Given
    let s = Setup::new();

    // When
    let result = s.run_cli(&["--sessions", "--source", "warp"]);

    // Then
    assert_eq!(result.exit_code, 2);
    assert!(
        result.stderr.contains("--sessions was removed in 0.3"),
        "{}",
        result.stderr
    );
}

#[test]
fn grep_with_kind_writes_only_sessions_whose_events_of_that_kind_match() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--grep", "npm test", "--kind", "command,tool_call"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(sorted_dir(&s.sessions_dir()), vec!["c1.jsonl"]);
}

#[test]
fn kind_without_grep_exits_2_before_any_io() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--kind", "command"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 2);
    assert!(
        result.stderr.contains("error: --kind only narrows --grep"),
        "{}",
        result.stderr
    );
    assert!(!Path::new(&s.out_dir).exists());
}

#[test]
fn an_unknown_kind_exits_2_naming_the_known_ones() {
    // Given
    let s = Setup::new();

    // When
    let mut args = s.export_args();
    args.extend(["--grep", "x", "--kind", "command,shell"]);
    let result = s.run_cli(&args);

    // Then
    assert_eq!(result.exit_code, 2);
    assert!(
        result
            .stderr
            .contains("error: --kind \"shell\" is not one of query, agent_message, command, tool_call, tool_result"),
        "{}",
        result.stderr
    );
}

fn agent_message_meta(s: &Setup) -> Object {
    let raw = fs::read_to_string(format!("{}/c1.jsonl", s.sessions_dir())).expect("c1 file");
    raw.lines()
        .filter_map(|line| js::json::parse(line).ok()?.as_object().cloned())
        .find(|event| event.get_str("kind") == Some("agent_message"))
        .and_then(|event| event.get("meta").and_then(|m| m.as_object()).cloned())
        .expect("an agent_message with meta")
}

#[test]
fn warp_field_paths_are_named_from_the_protos_the_run_was_given() {
    // Given — a local copy of the protos (a stand-in task.proto naming field 1 `title`)
    let s = Setup::new();
    let protos = format!("{}/tests/fixtures/warp-protos", env!("CARGO_MANIFEST_DIR"));

    // When
    let result = run_cli(
        &s.export_args(),
        ROOT,
        &[("HOME", &s.tmp.path()), ("AGENT_BLACKBOX_WARP_PROTOS", &protos)],
    );

    // Then
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert!(
        !result.stderr.contains("Warp field names unavailable"),
        "{}",
        result.stderr
    );
    let meta = agent_message_meta(&s);
    assert_eq!(meta.get_str("field_path"), Some("title"));
    assert_ne!(meta.get_str("confidence"), Some("schema-mismatch"));
}

#[test]
fn without_the_protos_warp_paths_stay_numbered_with_one_warning() {
    // Given — no local copy and no way to fetch (the harness points at a missing folder)
    let s = Setup::new();

    // When
    let result = s.run_cli(&s.export_args());

    // Then
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    let warnings: Vec<&str> = result
        .stderr
        .lines()
        .filter(|line| line.starts_with("warning: Warp field names unavailable"))
        .collect();
    assert_eq!(warnings.len(), 1, "{}", result.stderr);
    let meta = agent_message_meta(&s);
    assert_eq!(meta.get_str("field_path"), Some("1"));
    assert_eq!(meta.get_str("confidence"), Some("schema-mismatch"));
}
