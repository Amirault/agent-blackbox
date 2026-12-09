//! Sessions of a Datadog LLM Observability organization, read through an
//! in-memory span lister.

use std::sync::{Arc, Mutex};

use super::fixtures::datadog_spans::{agent_root, any_span, io, llm_call, ns, session_tags, tool_call};
use crate::adapters::datadog::conversation_reader::DatadogConversationReader;
use crate::adapters::datadog::span_lister::{DatadogSpan, DatadogSpanLister, SpanQuery};
use crate::domain::models::{EventDraft, EventKind, Role, SessionHeader, SessionInfo, Source};
use crate::domain::ordered_map::OrderedMap;
use crate::domain::ports::{ReadSessionsOptions, SessionReader};
use crate::domain::source_errors::ReadError;
use crate::js::{Object, Value, date};

type Queries = Arc<Mutex<Vec<SpanQuery>>>;

fn tag(span: &DatadogSpan, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    span.get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(|t| t.strip_prefix(prefix.as_str()).map(str::to_string))
}

/// In-memory lister filtering as the export API does (`filter[from]` on the
/// start, the `session_id` tag and the trace id exact), recording every query.
struct FakeLister {
    spans: Vec<DatadogSpan>,
    queries: Queries,
    fail_with: Option<ReadError>,
}

impl DatadogSpanLister for FakeLister {
    fn list_spans(&self, query: &SpanQuery) -> Result<Vec<DatadogSpan>, ReadError> {
        self.queries.lock().expect("queries").push(query.clone());
        if let Some(error) = &self.fail_with {
            return Err(error.clone());
        }
        let from = query.from.as_deref().map(date::parse).filter(|ms| !ms.is_nan());
        Ok(self
            .spans
            .iter()
            .filter(|s| from.is_none_or(|from| s.get("start_ns").and_then(Value::as_f64).unwrap_or(0.0) / 1e6 >= from))
            .filter(|s| {
                query
                    .session_id
                    .as_deref()
                    .is_none_or(|id| tag(s, "session_id").as_deref() == Some(id))
            })
            .filter(|s| {
                query
                    .trace_id
                    .as_deref()
                    .is_none_or(|id| s.get_str("trace_id") == Some(id))
            })
            .cloned()
            .collect())
    }
}

fn reader_over(spans: Vec<DatadogSpan>) -> (DatadogConversationReader<FakeLister>, Queries) {
    let queries: Queries = Arc::default();
    let lister = FakeLister {
        spans,
        queries: queries.clone(),
        fail_with: None,
    };
    (DatadogConversationReader::new(lister), queries)
}

fn s(value: &str) -> Value {
    Value::from(value)
}

fn at(iso: &str) -> Value {
    Value::from(ns(iso))
}

/// One agent run: the prompt, a shell tool call, the answer (each 1 s long).
fn run(trace_id: &str, session_id: &str, start: &str, prompt: &str, answer: &str) -> Vec<DatadogSpan> {
    let later = |seconds: f64| Value::from(ns(start) + seconds * 1e9);
    let root = format!("{trace_id}-root");
    vec![
        agent_root(
            prompt,
            &[
                ("span_id", s(&root)),
                ("trace_id", s(trace_id)),
                ("tags", session_tags(session_id)),
                ("start_ns", at(start)),
                ("duration", Value::from(3e9)),
            ],
        ),
        tool_call(
            "Bash",
            "git status",
            "nothing to commit",
            &[
                ("span_id", s(&format!("{trace_id}-tool"))),
                ("trace_id", s(trace_id)),
                ("tags", session_tags(session_id)),
                ("parent_id", s(&root)),
                ("start_ns", later(0.5)),
            ],
        ),
        llm_call(
            answer,
            &[
                ("span_id", s(&format!("{trace_id}-llm"))),
                ("trace_id", s(trace_id)),
                ("tags", session_tags(session_id)),
                ("parent_id", s(&root)),
                ("start_ns", later(1.5)),
            ],
        ),
    ]
}

fn options(since: Option<&str>, until: Option<&str>, conversation: Option<&str>) -> ReadSessionsOptions {
    ReadSessionsOptions {
        since: since.map(str::to_string),
        until: until.map(str::to_string),
        conversation: conversation.map(str::to_string),
        ..Default::default()
    }
}

fn info(conversation_id: &str, last_modified: &str) -> SessionInfo {
    SessionInfo {
        conversation_id: conversation_id.to_string(),
        last_modified: Some(last_modified.to_string()),
    }
}

fn drafts_of<'a>(read: &'a crate::domain::ports::SessionsRead, cid: &str) -> &'a [EventDraft] {
    &read.reads.get(&cid.to_string()).expect("gathered").drafts
}

fn summary(drafts: &[EventDraft]) -> Vec<(&str, Role, EventKind, &str)> {
    drafts
        .iter()
        .map(|d| (d.ts.as_str(), d.role, d.kind, d.content.as_str()))
        .collect()
}

#[test]
fn a_session_becomes_its_prompt_tool_call_tool_result_and_answer_in_time_order() {
    // Given
    let (reader, _) = reader_over(run(
        "tr-1",
        "sess-1",
        "2026-10-19T09:00:00.000Z",
        "fix the cart",
        "done",
    ));

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(read.source, Source::Datadog);
    assert_eq!(read.sessions, vec![info("sess-1", "2026-10-19T09:00:03.000Z")]);
    assert_eq!(
        summary(drafts_of(&read, "sess-1")),
        vec![
            ("2026-10-19T09:00:00.000Z", Role::User, EventKind::Query, "fix the cart"),
            (
                "2026-10-19T09:00:00.500Z",
                Role::Assistant,
                EventKind::ToolCall,
                "git status"
            ),
            (
                "2026-10-19T09:00:01.500Z",
                Role::Tool,
                EventKind::ToolResult,
                "nothing to commit"
            ),
            (
                "2026-10-19T09:00:02.500Z",
                Role::Assistant,
                EventKind::AgentMessage,
                "done"
            ),
        ]
    );
}

#[test]
fn every_event_names_its_span_trace_kind_and_ml_app_and_a_tool_its_name_and_call_id() {
    // Given
    let (reader, _) = reader_over(run("tr-1", "sess-1", "2026-10-19T09:00:00.000Z", "fix", "done"));

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    let tool = &drafts_of(&read, "sess-1")[1];
    assert_eq!(
        tool.meta.to_json(),
        "{\"span_id\":\"tr-1-tool\",\"span_kind\":\"tool\",\"trace_id\":\"tr-1\",\"ml_app\":\"agent\",\"tool\":\"Bash\",\"tool_call_id\":\"tr-1-tool\"}"
    );
}

#[test]
fn a_tool_call_id_recorded_in_the_metadata_wins_over_the_span_id() {
    // Given
    let mut metadata = Object::new();
    metadata.insert("tool_id", "toolu_01");
    let span = tool_call(
        "Read",
        "{\"file\":\"a.rs\"}",
        "fn main",
        &[("metadata", Value::from(metadata))],
    );
    let (reader, _) = reader_over(vec![span]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    let drafts = drafts_of(&read, "sess-1");
    assert_eq!(drafts[0].content, "{\"file\":\"a.rs\"}");
    assert_eq!(drafts[0].meta.get_str("tool_call_id"), Some("toolu_01"));
    assert_eq!(drafts[1].meta.get_str("tool_call_id"), Some("toolu_01"));
}

#[test]
fn spans_without_a_session_tag_join_their_trace() {
    // Given
    let mut bare = run("tr-bare", "", "2026-10-19T10:00:00.000Z", "bare", "b");
    for span in &mut bare {
        span.insert("tags", Value::Array(vec![]));
    }
    let (reader, _) = reader_over(bare);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(read.sessions, vec![info("tr-bare", "2026-10-19T10:00:03.000Z")]);
    assert_eq!(drafts_of(&read, "tr-bare")[0].content, "bare");
}

#[test]
fn without_since_the_listing_covers_the_retention_window() {
    // Given
    let (reader, queries) = reader_over(vec![]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(read.sessions, vec![]);
    assert_eq!(
        queries.lock().expect("queries").clone(),
        vec![SpanQuery {
            from: Some("now-15d".to_string()),
            ..Default::default()
        }]
    );
}

#[test]
fn since_lists_from_the_cutoff_then_reads_each_changed_session_whole() {
    // Given
    let mut spans = run("tr-old", "sess-1", "2026-09-30T09:00:00.000Z", "first run", "a");
    spans.extend(run("tr-new", "sess-1", "2026-10-02T09:00:00.000Z", "second run", "b"));
    spans.extend(run("tr-gone", "sess-0", "2026-09-28T09:00:00.000Z", "too old", "c"));
    let (reader, recorded) = reader_over(spans);

    // When
    let read = reader
        .read_sessions(&options(Some("2026-10-01"), None, None))
        .expect("read");

    // Then
    assert_eq!(read.sessions, vec![info("sess-1", "2026-10-02T09:00:03.000Z")]);
    let prompts: Vec<&str> = drafts_of(&read, "sess-1")
        .iter()
        .filter(|d| d.kind == EventKind::Query)
        .map(|d| d.content.as_str())
        .collect();
    assert_eq!(prompts, vec!["first run", "second run"]);
    assert_eq!(
        recorded.lock().expect("queries").clone(),
        vec![
            SpanQuery {
                from: Some("2026-10-01T00:00:00.000Z".to_string()),
                ..Default::default()
            },
            SpanQuery {
                from: Some("now-15d".to_string()),
                session_id: Some("sess-1".to_string()),
                ..Default::default()
            },
        ]
    );
}

#[test]
fn until_leaves_out_the_sessions_active_after_it() {
    // Given
    let mut spans = run("tr-1", "sess-1", "2026-10-01T09:00:00.000Z", "a", "a");
    spans.extend(run("tr-2", "sess-2", "2026-10-03T09:00:00.000Z", "b", "b"));
    let (reader, _) = reader_over(spans);

    // When
    let read = reader
        .read_sessions(&options(None, Some("2026-10-02"), None))
        .expect("read");

    // Then
    assert_eq!(read.sessions, vec![info("sess-1", "2026-10-01T09:00:03.000Z")]);
}

#[test]
fn a_session_stored_with_the_same_stamp_is_enumerated_but_not_gathered() {
    // Given
    let (reader, _) = reader_over(run("tr-1", "sess-1", "2026-10-19T09:00:00.000Z", "a", "b"));
    let mut stored = OrderedMap::new();
    stored.insert(
        "sess-1".to_string(),
        SessionHeader::fresh(
            "sess-1",
            Source::Datadog,
            Some("2026-10-19T09:00:03.000Z"),
            "2026-10-20T00:00:00.000Z",
        ),
    );

    // When
    let read = reader
        .read_sessions(&ReadSessionsOptions {
            stored_by_cid: stored,
            ..Default::default()
        })
        .expect("read");

    // Then
    assert_eq!(read.sessions.len(), 1);
    assert!(read.reads.is_empty());
}

#[test]
fn a_conversation_is_listed_by_its_session_tag_else_as_a_trace() {
    // Given
    let mut spans = run("tr-1", "sess-1", "2026-10-19T09:00:00.000Z", "in session", "a");
    let mut lone = run("tr-lone", "", "2026-10-19T10:00:00.000Z", "lone trace", "b");
    for span in &mut lone {
        span.insert("tags", Value::Array(vec![]));
    }
    spans.extend(lone);
    let (reader, recorded) = reader_over(spans);

    // When
    let session = reader
        .read_sessions(&options(None, None, Some("sess-1")))
        .expect("read");
    let trace = reader
        .read_sessions(&options(None, None, Some("tr-lone")))
        .expect("read");

    // Then
    assert_eq!(drafts_of(&session, "sess-1")[0].content, "in session");
    assert_eq!(drafts_of(&trace, "tr-lone")[0].content, "lone trace");
    let queries = recorded.lock().expect("queries").clone();
    let by = |session_id: Option<&str>, trace_id: Option<&str>| SpanQuery {
        from: Some("now-15d".to_string()),
        session_id: session_id.map(str::to_string),
        trace_id: trace_id.map(str::to_string),
    };
    assert_eq!(
        queries,
        vec![
            by(Some("sess-1"), None),
            by(Some("tr-lone"), None),
            by(None, Some("tr-lone"))
        ]
    );
}

#[test]
fn an_llm_span_records_its_model_and_token_counts_without_the_costs() {
    // Given
    let mut metrics = Object::new();
    metrics.insert("input_tokens", 10.0);
    metrics.insert("output_tokens", 5.0);
    metrics.insert("total_tokens", 15.0);
    metrics.insert("estimated_total_cost", 7500.0);
    let span = llm_call("", &[("parent_id", s("undefined")), ("metrics", Value::from(metrics))]);
    let (reader, _) = reader_over(vec![span]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    let answer = &drafts_of(&read, "sess-1")[0];
    assert_eq!(answer.kind, EventKind::AgentMessage);
    assert_eq!(answer.content, "");
    assert_eq!(answer.meta.get_str("model"), Some("claude-opus-5-5"));
    assert_eq!(
        answer.meta.get("usage").map(Value::to_json).as_deref(),
        Some("{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15}")
    );
}

#[test]
fn an_llm_span_without_text_nor_tokens_writes_no_event() {
    // Given
    let (reader, _) = reader_over(vec![llm_call("", &[])]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(drafts_of(&read, "sess-1"), Vec::<EventDraft>::new());
}

#[test]
fn a_root_agent_output_is_its_answer() {
    // Given
    let span = agent_root("deploy", &[("output", io("rolled back"))]);
    let (reader, _) = reader_over(vec![span]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(
        summary(drafts_of(&read, "sess-1")),
        vec![
            ("2026-10-19T09:00:00.000Z", Role::User, EventKind::Query, "deploy"),
            (
                "2026-10-19T09:00:01.000Z",
                Role::Assistant,
                EventKind::AgentMessage,
                "rolled back"
            ),
        ]
    );
}

#[test]
fn sub_agents_tasks_and_workflows_write_no_event() {
    // Given
    let spans = vec![
        agent_root("delegated", &[("parent_id", s("root-span"))]),
        with_kind("task"),
        with_kind("workflow"),
        with_kind("retrieval"),
    ];
    let (reader, _) = reader_over(spans);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(drafts_of(&read, "sess-1"), Vec::<EventDraft>::new());
}

/// A root span of `kind` carrying an input and an output.
fn with_kind(kind: &str) -> DatadogSpan {
    let mut span = any_span();
    span.insert("span_kind", kind);
    span.insert("parent_id", "undefined");
    span.insert("input", io("in"));
    span.insert("output", io("out"));
    span
}

#[test]
fn the_session_records_who_ran_it_from_the_user_email_tag() {
    // Given
    let span = agent_root(
        "hi",
        &[(
            "tags",
            Value::Array(vec![s("session_id:sess-1"), s("user.email:dev@example.com")]),
        )],
    );
    let (reader, _) = reader_over(vec![span]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(
        read.reads.get(&"sess-1".to_string()).expect("read").user.as_deref(),
        Some("dev@example.com")
    );
}

#[test]
fn a_listing_failure_stops_the_read() {
    // Given
    let lister = FakeLister {
        spans: vec![],
        queries: Arc::default(),
        fail_with: Some(ReadError::SourceAccess(
            "Datadog API 403 at https://api.datadoghq.com".to_string(),
        )),
    };

    // When
    let result = DatadogConversationReader::new(lister).read_sessions(&options(None, None, None));

    // Then
    assert_eq!(
        result.err(),
        Some(ReadError::SourceAccess(
            "Datadog API 403 at https://api.datadoghq.com".to_string()
        ))
    );
}

#[test]
fn a_tool_span_recorded_without_content_is_a_tool_call_named_by_its_tool() {
    // Given
    let mut span = tool_call("wrap_up", "", "", &[]);
    span.insert("input", Value::Null);
    span.insert("output", Value::Null);
    let (reader, _) = reader_over(vec![span]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    assert_eq!(
        summary(drafts_of(&read, "sess-1")),
        vec![(
            "2026-10-19T09:00:00.000Z",
            Role::Assistant,
            EventKind::ToolCall,
            "wrap_up"
        )]
    );
}

#[test]
fn a_span_the_api_returns_twice_writes_its_events_once() {
    // Given
    let span = tool_call("Read", "a.rs", "fn main", &[]);
    let (reader, _) = reader_over(vec![span.clone(), span]);

    // When
    let read = reader.read_sessions(&options(None, None, None)).expect("read");

    // Then
    let kinds: Vec<EventKind> = drafts_of(&read, "sess-1").iter().map(|d| d.kind).collect();
    assert_eq!(kinds, vec![EventKind::ToolCall, EventKind::ToolResult]);
}
