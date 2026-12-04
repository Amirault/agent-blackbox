//! Port of `jsonlSink.test.ts`.

use super::fixtures::TempDir;
use crate::adapters::jsonl::sink::JsonlSink;
use crate::domain::models::{EventRecord, SessionHeader, Source};
use crate::js::{Object, json, path};

fn header(conversation_id: &str) -> SessionHeader {
    SessionHeader::fresh(
        conversation_id,
        Source::Warp,
        Some("2026-06-30 10:30:00.000000"),
        "2026-06-30T12:00:00.000Z",
    )
}

fn event(seq: usize, content: &str) -> EventRecord {
    let mut meta = Object::new();
    meta.insert("field_path", "1");
    meta.insert("note", "has \"quotes\" and \n newline");
    let mut event = Object::new();
    event.insert("conversation_id", "c1");
    event.insert("seq", seq);
    event.insert("ts", format!("2026-06-30 10:0{seq}:00.000000"));
    event.insert("role", "assistant");
    event.insert("kind", "agent_message");
    event.insert("content", content);
    event.insert("meta", meta);
    event
}

// --- §9.9 jsonlSink JSONL validity ---

#[test]
fn values_with_newlines_and_quotes_write_valid_lines_that_round_trip() {
    // Given
    let tmp = TempDir::new("wa-99-");
    let out_dir = tmp.join("out");
    let events = vec![
        event(1, "line one\nwith newline and \"quotes\""),
        event(2, "plain content"),
        event(3, "multi\nline\ncontent"),
    ];
    let header = header("c1");

    // When
    let sink = JsonlSink::new(&out_dir);
    let out_path = sink.write_session(&header, &events).expect("write");
    assert_eq!(out_path, path::join(&[&out_dir, "sessions", "c1.jsonl"]));

    // Then — read back the raw file and split into physical lines
    let raw = std::fs::read_to_string(&out_path).expect("read");
    let lines: Vec<&str> = raw.split('\n').collect();
    // trailing newline => last element is ""
    assert_eq!(lines.last(), Some(&""));
    let json_lines = &lines[..lines.len() - 1];

    // every line is valid JSON (a raw newline in a value would break this)
    let parsed: Vec<Object> = json_lines
        .iter()
        .map(|l| json::parse(l).expect("valid JSON").as_object().expect("object").clone())
        .collect();

    // line 1 is the session_header
    assert_eq!(parsed[0].get_str("type"), Some("session_header"));
    assert_eq!(parsed[0].get_str("conversation_id"), Some("c1"));

    // exactly 1 header + N event lines
    assert_eq!(json_lines.len(), 1 + events.len());

    // no raw newline inside any value: each serialized line contains no literal \n
    for line in json_lines {
        assert!(!line.contains('\n'));
    }

    // round-trip: header + events reconstructed
    assert_eq!(parsed[0], header.raw);
    assert_eq!(parsed[1..].to_vec(), events);
}

#[test]
fn atomic_write_leaves_no_temp_file_in_the_output_directory() {
    // Given
    let tmp = TempDir::new("wa-99-");
    let out_dir = tmp.join("out");

    // When
    JsonlSink::new(&out_dir)
        .write_session(&header("c1"), &[event(1, "plain")])
        .expect("write");

    // Then — only the target .jsonl exists; no leftover .tmp staging files
    let files: Vec<String> = std::fs::read_dir(path::join(&[&out_dir, "sessions"]))
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec!["c1.jsonl".to_string()]);
    assert!(files.iter().all(|f| {
        !std::path::Path::new(f)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
    }));
}
