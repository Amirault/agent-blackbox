//! Run the session export into a directory and read the written files back.

use crate::adapters::jsonl::session_file_name::session_file_name;
use crate::adapters::jsonl::session_store::JsonlSessionStore;
use crate::domain::models::{SessionRunSummary, Source};
use crate::domain::ports::SessionReader;
use crate::js::{Object, json, path};
use crate::usecases::extract_sessions::{ExtractSessionsOptions, extract_sessions};

/// Export every session of `reader` into `<out_dir>/sessions/`.
pub fn export(reader: &dyn SessionReader, out_dir: &str, source: Source) -> SessionRunSummary {
    extract_sessions(
        reader,
        &JsonlSessionStore::new(out_dir),
        ExtractSessionsOptions {
            source,
            since: None,
            until: None,
            conversation: None,
            grep: None,
            grep_kinds: Vec::new(),
            no_merge: false,
            extracted_at: "2026-12-01T09:30:00.000Z".to_string(),
        },
    )
    .expect("extract sessions")
}

/// Every line of one written session file: the header first, then its events.
pub fn session_lines(out_dir: &str, conversation_id: &str) -> Vec<Object> {
    let file = path::join(&[
        out_dir,
        "sessions",
        &format!("{}.jsonl", session_file_name(conversation_id)),
    ]);
    let raw = std::fs::read_to_string(file).expect("read session file");
    raw.split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| json::parse(line).expect("json").as_object().expect("object").clone())
        .collect()
}

/// The events of one written session file (its header dropped).
pub fn session_events(out_dir: &str, conversation_id: &str) -> Vec<Object> {
    session_lines(out_dir, conversation_id).split_off(1)
}
