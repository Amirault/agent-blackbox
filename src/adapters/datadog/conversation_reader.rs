//! Sessions of a Datadog LLM Observability organization, read-only.
//!
//! A conversation is the `session_id:` tag of a span, else its `trace_id`. The lister is injected, so the
//! reader never touches the network.

use std::collections::HashSet;

use crate::adapters::datadog::span_lister::{DatadogSpan, DatadogSpanLister, SpanQuery};
use crate::adapters::parallel::parallel_map_with;
use crate::domain::merge_events::stable_sort_by;
use crate::domain::models::{EventDraft, EventKind, Role, SessionInfo, Source};
use crate::domain::ordered_map::OrderedMap;
use crate::domain::ports::{ReadSessionsOptions, SessionGather, SessionReader, SessionsRead};
use crate::domain::skip_unchanged::should_gather;
use crate::domain::source_errors::ReadError;
use crate::domain::stamps::parse_since_utc;
use crate::js::string::locale_compare;
use crate::js::{Object, Value, date};

/// LLM Observability keeps spans 15 days: a listing without `--since` covers them all.
const RETENTION_WINDOW: &str = "now-15d";
/// Sessions fetched at once: the API answers slowly, the CPU work is small.
const REQUESTS_IN_FLIGHT: usize = 8;
/// The `parent_id` of a trace's root span.
const NO_PARENT: &str = "undefined";
const SESSION_TAG: &str = "session_id";
const USER_TAG: &str = "user.email";
const NANOS_PER_MILLI: f64 = 1e6;

pub struct DatadogConversationReader<L: DatadogSpanLister> {
    lister: L,
}

impl<L: DatadogSpanLister> DatadogConversationReader<L> {
    pub fn new(lister: L) -> Self {
        Self { lister }
    }

    fn list(
        &self,
        from: &str,
        session_id: Option<&str>,
        trace_id: Option<&str>,
    ) -> Result<Vec<DatadogSpan>, ReadError> {
        self.lister.list_spans(&SpanQuery {
            from: Some(from.to_string()),
            session_id: session_id.map(str::to_string),
            trace_id: trace_id.map(str::to_string),
        })
    }

    /// One conversation: its session's spans, else the trace it names.
    fn spans_of_one(&self, conversation: &str) -> Result<Vec<DatadogSpan>, ReadError> {
        let spans = self.list(RETENTION_WINDOW, Some(conversation), None)?;
        if !spans.is_empty() {
            return Ok(spans);
        }
        self.list(RETENTION_WINDOW, None, Some(conversation))
    }

    /// A windowed listing only sees a session's recent spans: the session is read whole.
    fn whole(&self, group: &ConversationGroup, windowed: bool) -> Result<Vec<DatadogSpan>, ReadError> {
        if !windowed || !group.is_session {
            return Ok(group.spans.clone());
        }
        self.list(RETENTION_WINDOW, Some(&group.info.conversation_id), None)
    }
}

impl<L: DatadogSpanLister + Sync> SessionReader for DatadogConversationReader<L> {
    /// One listing enumerates the conversations active in the window (stamped
    /// with their latest span end); only the changed ones are gathered.
    fn read_sessions(&self, options: &ReadSessionsOptions) -> Result<SessionsRead, ReadError> {
        let cutoff = match options.since.as_deref().and_then(parse_since_utc) {
            None => None,
            Some(ms) => Some(date::to_iso_string(ms).ok_or_else(invalid_time)?),
        };
        let spans = match &options.conversation {
            Some(conversation) => self.spans_of_one(conversation)?,
            None => self.list(cutoff.as_deref().unwrap_or(RETENTION_WINDOW), None, None)?,
        };
        let mut groups = group_by_conversation(spans)?;
        groups.retain(|g| {
            options
                .conversation
                .as_ref()
                .is_none_or(|c| *c == g.info.conversation_id)
                && g.last_activity.is_none_or(|ms| options.admits_activity(ms))
        });
        let windowed = cutoff.is_some() && options.conversation.is_none();
        let changed: Vec<&ConversationGroup> = groups.iter().filter(|g| should_gather(&g.info, options)).collect();
        let gathered = parallel_map_with(REQUESTS_IN_FLIGHT, &changed, |group| {
            gather(&group.info.conversation_id, &self.whole(group, windowed)?, group)
        });
        let mut reads = OrderedMap::new();
        for (group, gather) in changed.iter().zip(gathered) {
            reads.insert(group.info.conversation_id.clone(), gather?);
        }
        Ok(SessionsRead {
            source: Source::Datadog,
            sessions: groups.into_iter().map(|g| g.info).collect(),
            reads,
        })
    }
}

struct ConversationGroup {
    info: SessionInfo,
    spans: Vec<DatadogSpan>,
    last_activity: Option<f64>,
    is_session: bool,
}

fn invalid_time() -> ReadError {
    ReadError::Other("Invalid time value".to_string())
}

fn non_empty<'a>(span: &'a Object, key: &str) -> Option<&'a str> {
    span.get_str(key).filter(|s| !s.is_empty())
}

/// The value of the first `key:value` tag of the span.
fn tag<'a>(span: &'a Object, key: &str) -> Option<&'a str> {
    span.get("tags")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .find_map(|t| t.strip_prefix(key).and_then(|rest| rest.strip_prefix(':')))
        .filter(|v| !v.is_empty())
}

fn conversation_of(span: &Object) -> String {
    tag(span, SESSION_TAG)
        .or_else(|| span.get_str("trace_id"))
        .unwrap_or_default()
        .to_string()
}

fn start_ms(span: &Object) -> f64 {
    span.get("start_ns").and_then(Value::as_f64).unwrap_or(f64::NAN) / NANOS_PER_MILLI
}

fn end_ms(span: &Object) -> f64 {
    start_ms(span) + span.get("duration").and_then(Value::as_f64).unwrap_or(0.0) / NANOS_PER_MILLI
}

fn group_by_conversation(spans: Vec<DatadogSpan>) -> Result<Vec<ConversationGroup>, ReadError> {
    let mut groups: OrderedMap<String, ConversationGroup> = OrderedMap::new();
    for span in spans {
        let cid = conversation_of(&span);
        let group = groups.entry_or_insert_with(cid.clone(), || ConversationGroup {
            info: SessionInfo {
                conversation_id: cid.clone(),
                last_modified: None,
            },
            spans: Vec::new(),
            last_activity: None,
            is_session: false,
        });
        group.is_session |= tag(&span, SESSION_TAG) == Some(cid.as_str());
        let end = end_ms(&span);
        if end.is_finite() {
            group.last_activity = Some(group.last_activity.map_or(end, |latest| latest.max(end)));
        }
        group.spans.push(span);
    }
    let mut out = Vec::new();
    for (_, mut group) in groups.into_entries() {
        group.info.last_modified = match group.last_activity {
            None => None,
            Some(ms) => Some(date::to_iso_string(ms).ok_or_else(invalid_time)?),
        };
        out.push(group);
    }
    stable_sort_by(&mut out, |a, b| {
        locale_compare(&a.info.conversation_id, &b.info.conversation_id)
    });
    Ok(out)
}

/// The API may return a span twice: each span id writes its events once.
fn gather(cid: &str, spans: &[DatadogSpan], group: &ConversationGroup) -> Result<SessionGather, ReadError> {
    let mut seen = HashSet::new();
    let mut drafts = Vec::new();
    for span in spans.iter().filter(|s| seen.insert(s.get_str("span_id"))) {
        drafts.extend(drafts_of(cid, span)?);
    }
    stable_sort_by(&mut drafts, |a, b| a.ts.cmp(&b.ts));
    Ok(SessionGather {
        drafts,
        skipped: vec![],
        last_modified: group.info.last_modified.clone(),
        user: spans.iter().find_map(|s| tag(s, USER_TAG)).map(str::to_string),
    })
}

/// A span → its events: a root `agent` input is the `query` and its output an
/// `agent_message`; an `llm` output an `agent_message` (with its model and
/// token counts, kept without text when it counts tokens); a `tool` input a
/// `tool_call` (its name when recorded without input) and its output a
/// `tool_result`. Inputs are stamped at the start, outputs at the end.
fn drafts_of(cid: &str, span: &Object) -> Result<Vec<EventDraft>, ReadError> {
    let started = date::to_iso_string(start_ms(span)).ok_or_else(invalid_time)?;
    let ended = date::to_iso_string(end_ms(span)).ok_or_else(invalid_time)?;
    let meta = base_meta(span);
    let mut drafts = Vec::new();
    let mut event = |ts: &str, role: Role, kind: EventKind, content: Option<String>, extra: Object| {
        let Some(content) = content else { return };
        let mut event_meta = meta.clone();
        for (k, v) in extra.iter() {
            event_meta.insert(k.as_str(), v.clone());
        }
        drafts.push(EventDraft {
            conversation_id: cid.to_string(),
            ts: ts.to_string(),
            role,
            kind,
            content,
            meta: event_meta,
        });
    };
    match span.get_str("span_kind") {
        Some("llm") => {
            let usage = usage_of(span);
            let text = text_of(span, "output");
            let content = if usage.contains_key("usage") {
                Some(text.unwrap_or_default())
            } else {
                text
            };
            event(&ended, Role::Assistant, EventKind::AgentMessage, content, usage);
        }
        Some("tool") => {
            let tool = tool_meta(span);
            let call = text_of(span, "input").or_else(|| non_empty(span, "name").map(str::to_string));
            event(&started, Role::Assistant, EventKind::ToolCall, call, tool.clone());
            event(&ended, Role::Tool, EventKind::ToolResult, text_of(span, "output"), tool);
        }
        Some("agent") if span.get_str("parent_id") == Some(NO_PARENT) => {
            event(
                &started,
                Role::User,
                EventKind::Query,
                text_of(span, "input"),
                Object::new(),
            );
            event(
                &ended,
                Role::Assistant,
                EventKind::AgentMessage,
                text_of(span, "output"),
                Object::new(),
            );
        }
        _ => {}
    }
    Ok(drafts)
}

fn base_meta(span: &Object) -> Object {
    let mut meta = Object::new();
    for key in ["span_id", "span_kind", "trace_id", "ml_app"] {
        if let Some(value) = span.get(key).filter(|v| !v.is_null()) {
            meta.insert(key, value.clone());
        }
    }
    meta
}

fn tool_meta(span: &Object) -> Object {
    let mut tool = Object::new();
    if let Some(name) = non_empty(span, "name") {
        tool.insert("tool", name);
    }
    let recorded = span
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| non_empty(m, "tool_id"))
        .map(Value::from);
    if let Some(id) = recorded.or_else(|| span.get("span_id").cloned()) {
        tool.insert("tool_call_id", id);
    }
    tool
}

/// The `model` and the token counts (`*_tokens` metrics) of an `llm` span,
/// each only when recorded.
fn usage_of(span: &Object) -> Object {
    let mut usage = Object::new();
    if let Some(model) = non_empty(span, "model_name") {
        usage.insert("model", model);
    }
    let tokens: Object = span
        .get("metrics")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Object::iter)
        .filter(|(key, value)| key.ends_with("_tokens") && value.as_f64().is_some())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let counts = tokens
        .iter()
        .any(|(key, value)| key != "total_tokens" && value.as_f64().is_some_and(|n| n > 0.0));
    if counts {
        usage.insert("usage", Value::from(tokens));
    }
    usage
}

/// The non-empty text of a span's `input` or `output`: its `value`, else the
/// contents of its `messages`.
fn text_of(span: &Object, io: &str) -> Option<String> {
    let io = span.get(io).and_then(Value::as_object)?;
    let text = match io.get("value") {
        Some(Value::String(value)) => value.clone(),
        Some(value) if !value.is_null() => value.to_json(),
        _ => io
            .get("messages")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|m| non_empty(m, "content"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    Some(text).filter(|t| !t.is_empty())
}
