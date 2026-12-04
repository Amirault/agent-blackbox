//! Claude Code JSONL transcripts (`~/.claude/projects/**/*.jsonl`).
//!
//! Conversations are keyed by `sessionId`, so subagent transcripts
//! (`<session>/subagents/agent-<id>.jsonl`) join their parent: one file per
//! `sessionId`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::adapters::jsonl::file::read_text;
use crate::adapters::parallel::parallel_map;
use crate::domain::merge_events::stable_sort_by;
use crate::domain::models::{EventDraft, EventKind, Role, SessionInfo, SkippedRow, Source};
use crate::domain::ordered_map::OrderedMap;
use crate::domain::ports::{ReadSessionsOptions, SessionGather, SessionReader, SessionsRead};
use crate::domain::skip_unchanged::should_gather;
use crate::domain::source_errors::ReadError;
use crate::js::string::{js_cmp, js_trim};
use crate::js::{Object, Value, date, json, path};

pub struct ClaudeCodeTranscriptReader {
    root_dir: String,
}

struct JsonlRecord {
    file_path: String,
    line_number: usize,
    value: Object,
}

/// One Claude Code session: its `<session>.jsonl` plus `<session>/subagents/agent-*.jsonl`.
struct SessionFiles {
    info: SessionInfo,
    stamp: String,
    files: Vec<String>,
}

impl ClaudeCodeTranscriptReader {
    pub fn new(root_dir: Option<String>) -> Self {
        let root_dir = root_dir.unwrap_or_else(|| path::join(&[&path::home_dir(), ".claude", "projects"]));
        Self { root_dir }
    }
}

impl SessionReader for ClaudeCodeTranscriptReader {
    /// One session per `sessionId`; `last_modified` is the latest mtime of its
    /// files (ISO-8601 UTC). Gathering maps every record of its files,
    /// with the session as the only bound conversation.
    fn read_sessions(&self, options: &ReadSessionsOptions) -> Result<SessionsRead, ReadError> {
        let mut selected = enumerate_sessions(&self.root_dir)?;
        if let Some(conversation) = &options.conversation {
            selected.retain(|s| &s.info.conversation_id == conversation);
        }
        selected.retain(|s| options.admits_activity(date::parse(&s.stamp)));
        let mut reads = OrderedMap::new();
        let to_gather: Vec<&SessionFiles> = selected.iter().filter(|s| should_gather(&s.info, options)).collect();
        let gathered = parallel_map(&to_gather, |session| gather_session(session, &self.root_dir));
        for (session, gather) in to_gather.iter().zip(gathered) {
            reads.insert(session.info.conversation_id.clone(), gather?);
        }
        Ok(SessionsRead {
            source: Source::ClaudeCode,
            sessions: selected.into_iter().map(|s| s.info).collect(),
            reads,
        })
    }
}

/// `fs.statSync(file).mtimeMs`.
fn mtime_ms(file: &str) -> Result<f64, ReadError> {
    let modified = fs::metadata(file)
        .and_then(|m| m.modified())
        .map_err(|e| ReadError::Other(e.to_string()))?;
    Ok(match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => duration_ms(d),
        Err(e) => -duration_ms(e.duration()),
    })
}

/// A duration in fractional milliseconds.
#[allow(clippy::as_conversions)] // u64 -> f64 has no From impl
fn duration_ms(d: std::time::Duration) -> f64 {
    d.as_secs() as f64 * 1000.0 + f64::from(d.subsec_nanos()) / 1e6
}

/// Group every transcript file by its session id, ordered by stamp then id.
fn enumerate_sessions(root_dir: &str) -> Result<Vec<SessionFiles>, ReadError> {
    if !Path::new(root_dir).is_dir() {
        return Err(ReadError::Other(format!(
            "Claude Code transcript root not found: {root_dir}"
        )));
    }
    let mut files_by_session: OrderedMap<String, Vec<String>> = OrderedMap::new();
    for file in list_jsonl_files(root_dir) {
        files_by_session
            .entry_or_insert_with(session_id_of_file(&file), Vec::new)
            .push(file);
    }
    let mut sessions = Vec::new();
    for (conversation_id, files) in files_by_session.into_entries() {
        let mut latest = f64::NEG_INFINITY;
        for file in &files {
            latest = latest.max(mtime_ms(file)?);
        }
        let stamp = date::to_iso_string(latest).ok_or_else(|| ReadError::Other("Invalid time value".to_string()))?;
        sessions.push(SessionFiles {
            info: SessionInfo {
                conversation_id,
                last_modified: Some(stamp.clone()),
            },
            stamp,
            files,
        });
    }
    stable_sort_by(&mut sessions, |a, b| {
        js_cmp(&a.stamp, &b.stamp).then_with(|| js_cmp(&a.info.conversation_id, &b.info.conversation_id))
    });
    Ok(sessions)
}

fn gather_session(session: &SessionFiles, root_dir: &str) -> Result<SessionGather, ReadError> {
    let bound: HashSet<String> = [session.info.conversation_id.clone()].into();
    let mut skipped = Vec::new();
    let mut drafts = Vec::new();
    for file in &session.files {
        let (records, file_skipped) = read_jsonl(file)?;
        skipped.extend(file_skipped);
        for record in &records {
            drafts.extend(drafts_from_record(record, &bound, root_dir, &mut skipped));
        }
    }
    Ok(SessionGather {
        drafts,
        skipped,
        last_modified: session.info.last_modified.clone(),
        user: None,
    })
}

fn session_id_of_file(file: &str) -> String {
    let parent = path::dirname(file);
    if path::basename(parent) == "subagents" {
        return path::basename(path::dirname(parent)).to_string();
    }
    path::basename_without(file, ".jsonl").to_string()
}

/// Every `*.jsonl` file under `root_dir` (symlinks not followed), sorted.
fn list_jsonl_files(root_dir: &str) -> Vec<String> {
    let mut files = Vec::new();
    collect_jsonl_files(root_dir, &mut files);
    files.sort_by(|a, b| js_cmp(a, b));
    files
}

fn collect_jsonl_files(dir: &str, files: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let full = path::join(&[dir, &name]);
        let Ok(file_type) = entry.file_type() else { continue };
        if file_type.is_dir() {
            collect_jsonl_files(&full, files);
        } else if file_type.is_file()
            && Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        {
            files.push(full);
        }
    }
}

fn skipped_line(file: &str, line_number: usize, reason: &str) -> SkippedRow {
    SkippedRow::new("claude_code_transcripts", reason, format!("{file}:{line_number}"))
}

fn read_jsonl(file: &str) -> Result<(Vec<JsonlRecord>, Vec<SkippedRow>), ReadError> {
    let text = read_text(file).map_err(ReadError::Other)?;
    let mut records = Vec::new();
    let mut skipped = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let line_number = index + 1;
        if js_trim(line).is_empty() {
            continue;
        }
        match json::parse(line) {
            Ok(Value::Object(value)) => records.push(JsonlRecord {
                file_path: file.to_string(),
                line_number,
                value,
            }),
            Ok(_) => skipped.push(skipped_line(file, line_number, "json value is not an object")),
            Err(message) => skipped.push(skipped_line(file, line_number, &format!("invalid JSON: {message}"))),
        }
    }
    Ok((records, skipped))
}

fn drafts_from_record(
    record: &JsonlRecord,
    bound: &HashSet<String>,
    root_dir: &str,
    skipped: &mut Vec<SkippedRow>,
) -> Vec<EventDraft> {
    let conversation_id = conversation_id(record);
    if !bound.contains(&conversation_id) {
        return vec![];
    }
    // Session metadata records (custom-title, last-prompt, …) are not events.
    let kind = record.value.get_str("type");
    if kind != Some("user") && kind != Some("assistant") {
        return vec![];
    }
    let Some(ts) = record.value.get_str("timestamp") else {
        skipped.push(skipped_line(&record.file_path, record.line_number, "missing timestamp"));
        return vec![];
    };
    let Some(Value::Object(message)) = record.value.get("message") else {
        return vec![];
    };
    let context = DraftContext {
        record,
        root_dir,
        conversation_id: &conversation_id,
        ts,
    };
    if kind == Some("user") {
        user_drafts(&context, message)
    } else {
        assistant_drafts(&context, message)
    }
}

struct DraftContext<'a> {
    record: &'a JsonlRecord,
    root_dir: &'a str,
    conversation_id: &'a str,
    ts: &'a str,
}

impl DraftContext<'_> {
    fn draft(&self, role: Role, kind: EventKind, content: String, extra: Vec<(&str, Option<Value>)>) -> EventDraft {
        let v = &self.record.value;
        let string_field = |key: &str| v.get_str(key).map(Value::from);
        let mut fields: Vec<(&str, Option<Value>)> = vec![
            ("uuid", string_field("uuid")),
            ("parent_uuid", string_field("parentUuid")),
            ("cwd", string_field("cwd")),
            ("git_branch", string_field("gitBranch")),
            ("claude_version", string_field("version")),
            ("is_sidechain", v.get("isSidechain").cloned()),
            (
                "source_file",
                Some(Value::from(path::relative(self.root_dir, &self.record.file_path))),
            ),
            ("source_line", Some(Value::from(self.record.line_number))),
        ];
        fields.extend(extra);
        let mut meta = Object::new();
        for (key, value) in fields {
            match value {
                None | Some(Value::Null) => {}
                Some(value) => meta.insert(key, value),
            }
        }
        EventDraft {
            conversation_id: self.conversation_id.to_string(),
            ts: self.ts.to_string(),
            role,
            kind,
            content,
            meta,
        }
    }
}

fn user_drafts(c: &DraftContext<'_>, message: &Object) -> Vec<EventDraft> {
    match message.get("content") {
        Some(Value::String(content)) => vec![c.draft(Role::User, EventKind::Query, content.clone(), vec![])],
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                let Value::Object(block) = block else { return None };
                match block.get_str("type") {
                    Some("tool_result") => Some(c.draft(
                        Role::Tool,
                        EventKind::ToolResult,
                        content_text(block.get("content")),
                        vec![("tool_call_id", block.get_str("tool_use_id").map(Value::from))],
                    )),
                    Some("text") => {
                        Some(c.draft(Role::User, EventKind::Query, content_text(block.get("text")), vec![]))
                    }
                    _ => None,
                }
            })
            .collect(),
        _ => vec![],
    }
}

fn assistant_drafts(c: &DraftContext<'_>, message: &Object) -> Vec<EventDraft> {
    let Some(Value::Array(blocks)) = message.get("content") else {
        return vec![];
    };
    let model = || message.get_str("model").map(Value::from);
    let message_id = || message.get_str("id").map(Value::from);
    blocks
        .iter()
        .filter_map(|block| {
            let Value::Object(block) = block else { return None };
            match block.get_str("type") {
                Some(kind @ ("text" | "thinking")) => {
                    let text = match block.get("text") {
                        None | Some(Value::Null) => block.get("thinking"),
                        some => some,
                    };
                    Some(c.draft(
                        Role::Assistant,
                        EventKind::AgentMessage,
                        content_text(text),
                        vec![
                            ("message_kind", Some(Value::from(kind))),
                            ("model", model()),
                            ("message_id", message_id()),
                        ],
                    ))
                }
                Some("tool_use") => {
                    let input = match block.get("input") {
                        Some(Value::Object(o)) => o.clone(),
                        _ => Object::new(),
                    };
                    let tool = block.get_str("name");
                    Some(c.draft(
                        Role::Assistant,
                        EventKind::ToolCall,
                        tool_call_content(tool, &input),
                        vec![
                            ("message_kind", Some(Value::from("tool_use"))),
                            ("tool", tool.map(Value::from)),
                            ("tool_call_id", block.get_str("id").map(Value::from)),
                            ("input", Some(Value::Object(input))),
                            ("model", model()),
                            ("message_id", message_id()),
                        ],
                    ))
                }
                _ => None,
            }
        })
        .collect()
}

fn tool_call_content(tool: Option<&str>, input: &Object) -> String {
    match input.get_str("command") {
        Some(command) if tool == Some("Bash") => command.to_string(),
        _ => input.to_json(),
    }
}

fn content_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| content_text(Some(item)))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(o)) => match o.get_str("text").or_else(|| o.get_str("content")) {
            Some(text) => text.to_string(),
            None => o.to_json(),
        },
        None | Some(Value::Null) => String::new(),
        Some(other) => other.to_json(),
    }
}

/// A subagent's records carry its parent's `sessionId`: they join that session.
fn conversation_id(record: &JsonlRecord) -> String {
    record.value.get_str("sessionId").map_or_else(
        || path::basename_without(&record.file_path, ".jsonl").to_string(),
        str::to_string,
    )
}
