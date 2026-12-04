//! The JSONL session store: `<outDir>/sessions/*.jsonl`, one file per conversation.

use std::fs;
use std::io::Read;

use crate::adapters::jsonl::file::{content_lines, node_io_message, read_text};
use crate::adapters::jsonl::session_file_name::session_file_name;
use crate::adapters::jsonl::sink::JsonlSink;
use crate::domain::models::{EventRecord, SessionFile, SessionHeader, Source};
use crate::domain::ports::{SessionStore, StoredSessionEntry, StoredSessions};
use crate::js::string::{js_cmp, js_trim};
use crate::js::{Object, Value, json, path};

/// Enough bytes for any well-formed `session_header` line, then some.
const FIRST_LINE_BUDGET: usize = 64 * 1024;

/// Read only a file's first physical line; `None` for an empty file.
fn read_first_line(file: &str) -> Result<Option<String>, String> {
    let mut handle = fs::File::open(file).map_err(|e| node_io_message(&e, "open", file))?;
    let mut chunk = vec![0u8; FIRST_LINE_BUDGET];
    let mut read = 0;
    while let Some(rest) = chunk.get_mut(read..)
        && !rest.is_empty()
    {
        match handle.read(rest) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(e) => return Err(node_io_message(&e, "read", file)),
        }
    }
    if read == 0 {
        return Ok(None);
    }
    chunk.truncate(read);
    let text = String::from_utf8_lossy(&chunk).into_owned();
    Ok(Some(match text.split_once('\n') {
        Some((first, _)) => first.to_string(),
        None => text,
    }))
}

fn parse_header_line(line: Option<&str>, file: &str) -> Result<SessionHeader, String> {
    let line = match line {
        Some(l) if !js_trim(l).is_empty() => l,
        _ => return Err(format!("corrupt session file \"{file}\": empty file")),
    };
    let parsed =
        json::parse(line).map_err(|_| format!("corrupt session file \"{file}\": header line is not valid JSON"))?;
    let not_header = || format!("corrupt session file \"{file}\": first line is not a session_header");
    let Value::Object(raw) = parsed else {
        return Err(not_header());
    };
    let conversation_id = match raw.get("conversation_id") {
        Some(Value::String(s)) => s.clone(),
        _ => return Err(not_header()),
    };
    let last_modified = match raw.get("last_modified") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) => None,
        _ => return Err(not_header()),
    };
    if raw.get_str("type") != Some("session_header") {
        return Err(not_header());
    }
    Ok(SessionHeader {
        conversation_id,
        source: raw.get("source").cloned().unwrap_or_default(),
        last_modified,
        raw,
    })
}

fn guard(file_name: &str, file: &str) -> Result<SessionHeader, String> {
    let header = parse_header_line(read_first_line(file)?.as_deref(), file)?;
    if session_file_name(&header.conversation_id) != file_name {
        return Err(format!(
            "session file conversation mismatch: file \"{file_name}.jsonl\" holds conversation \"{}\" — this looks like a collision or manual tampering",
            header.conversation_id
        ));
    }
    Ok(header)
}

fn source_matches(header: &SessionHeader, source: Source) -> bool {
    header.source.as_str() == Some(source.as_str())
}

/// Scan `<outDir>/sessions/*.jsonl`, reading each file's FIRST LINE only.
///
/// A corrupt file or a header-vs-filename conversation mismatch fails the run
/// loudly — unless `no_merge`, where each violation becomes a warning and the
/// entry is skipped. A file of another source is set aside in
/// `other_sources`: it only conflicts if this run gathers its conversation.
pub fn scan_stored_sessions(sessions_dir: &str, source: Source, no_merge: bool) -> Result<StoredSessions, String> {
    let mut result = StoredSessions::default();
    let Ok(entries) = fs::read_dir(sessions_dir) else {
        return Ok(result);
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.strip_suffix(".jsonl").is_some())
        .collect();
    names.sort_by(|a, b| js_cmp(a, b));

    for name in names {
        let file = path::join(&[sessions_dir, &name]);
        let file_name = name.strip_suffix(".jsonl").unwrap_or(&name).to_string();
        let header = match guard(&file_name, &file) {
            Ok(header) => header,
            Err(error) => {
                if !no_merge {
                    return Err(format!(
                        "{error} — refusing to continue; fix or remove the file, or re-run with --no-merge to replace it"
                    ));
                }
                result
                    .warnings
                    .push(format!("replacing stored session (--no-merge): {error}"));
                continue;
            }
        };
        let cid = header.conversation_id.clone();
        let entry = StoredSessionEntry {
            file_name: file_name.clone(),
            path: file,
            header,
        };
        if !source_matches(&entry.header, source) {
            result.other_sources.insert(cid, entry);
            continue;
        }
        if let Some(previous) = result.by_cid.get(&cid) {
            let error = format!(
                "duplicate session files for conversation \"{cid}\": \"{}.jsonl\" and \"{file_name}.jsonl\"",
                previous.file_name
            );
            if !no_merge {
                return Err(format!(
                    "{error} — refusing to continue; fix or remove one, or re-run with --no-merge"
                ));
            }
            result
                .warnings
                .push(format!("replacing stored session (--no-merge): {error}"));
            continue;
        }
        result.by_cid.insert(cid, entry);
    }
    Ok(result)
}

/// Fully load one stored session file (header + events) for the decay-safe
/// merge. Fails on any unparseable line.
pub fn load_stored_session(file: &str) -> Result<SessionFile, String> {
    let raw = read_text(file)?;
    let lines = content_lines(&raw);
    let Some(&first_line) = lines.first() else {
        return Err(format!("corrupt session file \"{file}\": empty file"));
    };
    let header = parse_header_line(Some(first_line), file)?;
    let mut events = Vec::new();
    for (i, line) in lines.iter().enumerate().skip(1) {
        if line.is_empty() {
            continue;
        }
        let event = json::parse(line)
            .map_err(|_| format!("corrupt session file \"{file}\": line {} is not valid JSON", i + 1))?;
        events.push(match event {
            Value::Object(o) => o,
            _ => Object::new(),
        });
    }
    Ok(SessionFile { header, events })
}

/// [`SessionStore`] over `<outDir>/sessions/*.jsonl`.
pub struct JsonlSessionStore {
    out_dir: String,
}

impl JsonlSessionStore {
    pub fn new(out_dir: &str) -> Self {
        Self {
            out_dir: out_dir.to_string(),
        }
    }
}

impl SessionStore for JsonlSessionStore {
    fn scan(&self, source: Source, no_merge: bool) -> Result<StoredSessions, String> {
        scan_stored_sessions(&path::join(&[&self.out_dir, "sessions"]), source, no_merge)
    }

    fn load(&self, entry: &StoredSessionEntry) -> Result<SessionFile, String> {
        load_stored_session(&entry.path)
    }

    fn write(&self, header: &SessionHeader, events: &[EventRecord]) -> Result<String, String> {
        JsonlSink::new(&self.out_dir)
            .write_session(header, events)
            .map_err(|e| e.to_string())
    }
}
