//! The session export: every conversation, one file each.

use std::collections::HashSet;

use crate::domain::causal_sort::causal_order;
use crate::domain::merge_events::merge_event_lists;
use crate::domain::models::{EventRecord, SessionHeader, SessionRunSummary, Source, WrittenSession, session_event};
use crate::domain::ordered_map::OrderedMap;
use crate::domain::ports::{ReadSessionsOptions, SessionReader, SessionStore, StoredSessionEntry};
use crate::domain::session_grep::SessionGrep;
use crate::domain::source_errors::ReadError;

pub struct ExtractSessionsOptions {
    /// The run's source (drives the stored-file guards).
    pub source: Source,
    pub since: Option<String>,
    /// Raw `--until` value, when given.
    pub until: Option<String>,
    pub conversation: Option<String>,
    /// Raw `--grep` value, when given: only sessions whose events contain it are written.
    pub grep: Option<String>,
    /// `--kind`: the event kinds `--grep` inspects (empty: every kind).
    pub grep_kinds: Vec<String>,
    /// When true, replace stored session files instead of merging with them.
    pub no_merge: bool,
    /// When this run happened (ISO-8601 UTC), stamped on every written header.
    pub extracted_at: String,
}

/// Orchestrate the session export from a `SessionReader` into a `SessionStore`:
///
/// 1. Scan `<outDir>/sessions/*.jsonl` headers (first line only), guarded.
/// 2. Read the source once; only changed conversations are gathered.
/// 3. Per gathered conversation: causal order + seq 1..N, then decay-safe merge
///    with the stored file's events when present and not `no_merge`.
/// 4. Write every file atomically, after every load and merge succeeded, so a
///    mid-run failure leaves the disk untouched. Stored files outside this
///    run's enumeration are kept untouched — never GC'd.
pub fn extract_sessions(
    reader: &dyn SessionReader,
    store: &dyn SessionStore,
    options: ExtractSessionsOptions,
) -> Result<SessionRunSummary, ReadError> {
    let ExtractSessionsOptions {
        source,
        since,
        until,
        conversation,
        grep,
        grep_kinds,
        no_merge,
        extracted_at,
    } = options;
    let session_grep = grep.as_deref().map(|text| SessionGrep::new(text, &grep_kinds));

    let stored = store.scan(source, no_merge).map_err(ReadError::Other)?;
    let mut warnings = stored.warnings;
    let stored_by_cid: OrderedMap<String, SessionHeader> = stored
        .by_cid
        .iter()
        .map(|(cid, entry)| (cid.clone(), entry.header.clone()))
        .collect();

    let read = reader.read_sessions(&ReadSessionsOptions {
        since: since.clone(),
        until: until.clone(),
        conversation: conversation.clone(),
        stored_by_cid,
    })?;
    for cid in read.reads.keys() {
        let Some(other) = stored.other_sources.get(cid) else {
            continue;
        };
        if !no_merge {
            return Err(ReadError::Other(format!(
                "{} — refusing to continue; fix or remove the file, or re-run with --no-merge to replace it",
                other.source_mismatch(source)
            )));
        }
        warnings.push(format!(
            "replacing stored session (--no-merge): {}",
            other.source_mismatch(source)
        ));
    }

    let mut built: Vec<(SessionHeader, Vec<EventRecord>)> = Vec::new();
    let mut skipped_rows = Vec::new();
    for (cid, gather) in read.reads.iter() {
        let mut events: Vec<EventRecord> = causal_order(gather.drafts.clone())
            .iter()
            .enumerate()
            .map(|(i, d)| session_event(d, i + 1))
            .collect();
        if !no_merge && let Some(entry) = stored.by_cid.get(cid) {
            let stored_file = store.load(entry).map_err(ReadError::Other)?;
            events = merge_event_lists(&stored_file.events, &events);
        }
        built.push((
            SessionHeader::fresh(cid, source, gather.last_modified.as_deref(), &extracted_at)
                .with_user(gather.user.as_deref()),
            events,
        ));
        skipped_rows.extend(gather.skipped.iter().cloned());
    }

    let mut unmatched = Vec::new();
    if let Some(session_grep) = &session_grep {
        let (kept, dropped): (Vec<_>, Vec<_>) = built.into_iter().partition(|(_, events)| session_grep.matches(events));
        built = kept;
        unmatched.extend(dropped.into_iter().map(|(header, _)| header.conversation_id));
    }

    let mut written = Vec::new();
    for (header, events) in &built {
        let out_path = store.write(header, events).map_err(ReadError::Other)?;
        written.push(WrittenSession {
            conversation_id: header.conversation_id.clone(),
            path: out_path,
            events: events.len(),
        });
    }

    let gathered: HashSet<&String> = read.reads.keys().collect();
    let mut unchanged: Vec<String> = read
        .sessions
        .iter()
        .filter(|s| !gathered.contains(&s.conversation_id))
        .map(|s| s.conversation_id.clone())
        .collect();
    if let Some(session_grep) = &session_grep {
        let mut kept = Vec::new();
        for cid in unchanged {
            if stored_session_matches(store, &stored.by_cid, &cid, session_grep)? {
                kept.push(cid);
            } else {
                unmatched.push(cid);
            }
        }
        unchanged = kept;
    }
    let mut touched: HashSet<String> = written.iter().map(|w| w.path.clone()).collect();
    for cid in &unchanged {
        if let Some(entry) = stored.by_cid.get(cid) {
            touched.insert(entry.path.clone());
        }
    }
    let untouched = stored
        .by_cid
        .values()
        .filter(|e| !touched.contains(&e.path))
        .map(|e| e.path.clone())
        .collect();

    Ok(SessionRunSummary {
        since,
        until,
        conversation,
        grep,
        unmatched,
        enumerated: read.sessions.len(),
        written,
        unchanged,
        untouched,
        skipped_rows,
        warnings,
    })
}

fn stored_session_matches(
    store: &dyn SessionStore,
    stored_by_cid: &OrderedMap<String, StoredSessionEntry>,
    cid: &String,
    session_grep: &SessionGrep,
) -> Result<bool, ReadError> {
    let Some(entry) = stored_by_cid.get(cid) else {
        return Ok(false);
    };
    let stored_file = store.load(entry).map_err(ReadError::Other)?;
    Ok(session_grep.matches(&stored_file.events))
}
