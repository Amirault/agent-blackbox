//! Port of `langfuseConversationReader.test.ts`: how Langfuse observations
//! map to session events.

use super::fixtures::TempDir;
use super::fixtures::langfuse_observations::{any_observation, generation, terminal_call, trace_root, with};
use super::session_export::{export, session_events};
use crate::adapters::langfuse::conversation_reader::LangfuseConversationReader;
use crate::adapters::langfuse::observation_lister::{LangfuseObservation, LangfuseObservationLister, ObservationQuery};
use crate::domain::models::{EventDraft, Source};
use crate::domain::ports::{ReadSessionsOptions, SessionReader};
use crate::domain::source_errors::ReadError;
use crate::js::{Object, Value, json};

/// In-memory observation client: every observation is recent activity, and a
/// trace query returns that trace's observations.
struct FakeLister {
    observations: Vec<LangfuseObservation>,
}

impl LangfuseObservationLister for FakeLister {
    fn list_observations(&self, query: &ObservationQuery) -> Result<Vec<LangfuseObservation>, ReadError> {
        Ok(self
            .observations
            .iter()
            .filter(|o| {
                query
                    .trace_id
                    .as_deref()
                    .is_none_or(|id| o.get_str("traceId") == Some(id))
            })
            .cloned()
            .collect())
    }

    fn list_activity(&self, _query: &ObservationQuery) -> Result<Vec<LangfuseObservation>, ReadError> {
        Ok(self.observations.clone())
    }
}

fn create_reader(observations: Vec<LangfuseObservation>) -> LangfuseConversationReader<FakeLister> {
    LangfuseConversationReader::new(FakeLister { observations })
}

fn s(value: &str) -> Value {
    Value::from(value)
}

fn json_string(text: &str) -> Value {
    Value::from(json::quote(text))
}

fn agent_metadata(agent: &str) -> Value {
    let mut metadata = Object::new();
    metadata.insert("agent", agent);
    Value::from(metadata)
}

/// Every event draft the reader gathers, all sessions together.
fn read(reader: &LangfuseConversationReader<FakeLister>) -> Vec<EventDraft> {
    reader
        .read_sessions(&ReadSessionsOptions::default())
        .expect("read sessions")
        .reads
        .into_entries()
        .flat_map(|(_, gather)| gather.drafts)
        .collect()
}

fn meta_str<'a>(draft: &'a EventDraft, key: &str) -> Option<&'a str> {
    draft.meta.get_str(key)
}

/// Example 8: one Hermes session, a prompt, an answer and one terminal call.
fn example_eight_session() -> Vec<LangfuseObservation> {
    vec![
        trace_root(
            "implement increment 2",
            &[
                ("id", s("obs-1")),
                ("traceId", s("tr-0419")),
                ("startTime", s("2026-10-19T09:00:00.000Z")),
                ("metadata", agent_metadata("hermes")),
            ],
        ),
        terminal_call(
            "cat spec.md",
            &[
                ("id", s("obs-3")),
                ("traceId", s("tr-0419")),
                ("output", json_string("# Spec: …")),
                ("startTime", s("2026-10-19T09:00:05.000Z")),
            ],
        ),
        generation(
            "I will read the spec first",
            &[
                ("id", s("obs-2")),
                ("traceId", s("tr-0419")),
                ("startTime", s("2026-10-19T09:00:04.000Z")),
            ],
        ),
        terminal_call(
            "git status",
            &[
                ("id", s("obs-91")),
                ("traceId", s("tr-0419")),
                ("startTime", s("2026-10-19T09:00:01.000Z")),
            ],
        ),
    ]
}

// Observation → event mapping

#[test]
fn one_session_maps_to_query_agent_message_tool_call_and_tool_result_ordered_by_ts() {
    // Given
    let reader = create_reader(example_eight_session());
    let out = TempDir::new("lf-mapping-");

    // When
    export(&reader, &out.path(), Source::Langfuse);

    // Then
    let written = session_events(&out.path(), "hermes-0419");
    let events: Vec<(f64, &str, &str, &str, &str)> = written
        .iter()
        .map(|e| {
            (
                e.get("seq").and_then(Value::as_f64).expect("seq"),
                e.get_str("ts").expect("ts"),
                e.get_str("role").expect("role"),
                e.get_str("kind").expect("kind"),
                e.get_str("content").expect("content"),
            )
        })
        .collect();
    assert_eq!(
        events,
        vec![
            (
                1.0,
                "2026-10-19T09:00:00.000Z",
                "user",
                "query",
                "implement increment 2"
            ),
            (2.0, "2026-10-19T09:00:01.000Z", "assistant", "tool_call", "git status"),
            (
                3.0,
                "2026-10-19T09:00:04.000Z",
                "assistant",
                "agent_message",
                "I will read the spec first"
            ),
            (4.0, "2026-10-19T09:00:05.000Z", "assistant", "tool_call", "cat spec.md"),
            (5.0, "2026-10-19T09:00:05.000Z", "tool", "tool_result", "# Spec: …"),
        ]
    );
}

#[test]
fn tool_call_is_stamped_at_start_time_and_its_result_at_end_time() {
    // Given
    let reader = create_reader(vec![
        trace_root(
            "implement increment 2",
            &[("id", s("obs-root")), ("traceId", s("tr-0419"))],
        ),
        terminal_call(
            "git status",
            &[
                ("id", s("obs-test")),
                ("traceId", s("tr-0419")),
                ("output", json_string("Tests 12 passed")),
                ("startTime", s("2026-10-19T09:00:05.000Z")),
                ("endTime", s("2026-10-19T09:00:36.000Z")),
            ],
        ),
    ]);

    // When
    let drafts = read(&reader);

    // Then
    let tool: Vec<(&str, &str)> = drafts
        .iter()
        .filter(|d| meta_str(d, "observation_id") == Some("obs-test"))
        .map(|d| (d.kind.as_str(), d.ts.as_str()))
        .collect();
    assert_eq!(
        tool,
        vec![
            ("tool_call", "2026-10-19T09:00:05.000Z"),
            ("tool_result", "2026-10-19T09:00:36.000Z")
        ]
    );
}

#[test]
fn generation_answer_is_stamped_at_its_end_time() {
    // Given
    let mut observations = example_eight_session();
    observations.push(generation(
        "# Workflow Report",
        &[
            ("id", s("obs-report")),
            ("traceId", s("tr-0419")),
            ("startTime", s("2026-10-19T09:01:00.000Z")),
            ("endTime", s("2026-10-19T09:02:09.000Z")),
        ],
    ));
    let reader = create_reader(observations);

    // When
    let drafts = read(&reader);

    // Then
    let answer = drafts
        .iter()
        .find(|d| meta_str(d, "observation_id") == Some("obs-report"));
    assert_eq!(answer.map(|d| d.ts.as_str()), Some("2026-10-19T09:02:09.000Z"));
}

#[test]
fn tool_result_with_null_end_time_falls_back_to_start_time() {
    // Given
    let reader = create_reader(vec![terminal_call(
        "git status",
        &[
            ("id", s("obs-open")),
            ("output", json_string("partial")),
            ("startTime", s("2026-10-19T09:00:05.000Z")),
            ("endTime", Value::Null),
        ],
    )]);

    // When
    let drafts = read(&reader);

    // Then
    let result = drafts.iter().find(|d| d.kind.as_str() == "tool_result");
    assert_eq!(result.map(|d| d.ts.as_str()), Some("2026-10-19T09:00:05.000Z"));
}

#[test]
fn tool_call_and_result_share_the_observation_id_as_tool_call_id() {
    // Given
    let reader = create_reader(example_eight_session());

    // When
    let drafts = read(&reader);

    // Then
    let obs3: Vec<(&str, Option<&str>, Option<&str>)> = drafts
        .iter()
        .filter(|d| meta_str(d, "observation_id") == Some("obs-3"))
        .map(|d| (d.kind.as_str(), meta_str(d, "tool_call_id"), meta_str(d, "tool")))
        .collect();
    assert_eq!(
        obs3,
        vec![
            ("tool_call", Some("obs-3"), Some("terminal")),
            ("tool_result", Some("obs-3"), Some("terminal"))
        ]
    );
}

#[test]
fn trace_metadata_agent_is_recorded_as_session_source_on_every_event() {
    // Given
    let reader = create_reader(example_eight_session());

    // When
    let drafts = read(&reader);

    // Then
    let sources: Vec<Option<&str>> = drafts.iter().map(|d| meta_str(d, "session_source")).collect();
    assert_eq!(sources, vec![Some("hermes"); 5]);
}

#[test]
fn trace_whose_root_names_no_agent_has_no_session_source() {
    // Given
    let reader = create_reader(vec![terminal_call(
        "git status",
        &[("metadata", agent_metadata("not-the-trace"))],
    )]);

    // When
    let drafts = read(&reader);

    // Then
    let has_source: Vec<bool> = drafts.iter().map(|d| d.meta.contains_key("session_source")).collect();
    assert_eq!(has_source, vec![false]);
}

#[test]
fn observations_without_prompt_answer_or_tool_payload_produce_no_event() {
    // Given
    let reader = create_reader(vec![
        terminal_call("git status", &[("id", s("terminal"))]),
        with(
            any_observation(),
            &[
                ("id", s("prompt")),
                ("type", s("GENERATION")),
                ("input", json_string("system prompt")),
            ],
        ),
        with(
            any_observation(),
            &[
                ("id", s("event")),
                ("type", s("EVENT")),
                ("input", json_string("log line")),
            ],
        ),
        with(
            any_observation(),
            &[("id", s("empty")), ("type", s("TOOL")), ("name", s("read_file"))],
        ),
    ]);

    // When
    let drafts = read(&reader);

    // Then
    let ids: Vec<Option<&str>> = drafts.iter().map(|d| meta_str(d, "observation_id")).collect();
    assert_eq!(ids, vec![Some("terminal")]);
}

fn usage_details() -> Value {
    let mut usage = Object::new();
    usage.insert("input", 7174.0);
    usage.insert("output", 8747.0);
    usage.insert("cache_read_input_tokens", 29056.0);
    Value::from(usage)
}

#[test]
fn generation_records_its_model_and_usage_details() {
    // Given
    let reader = create_reader(vec![generation(
        "I'll start by running the spec marker.",
        &[
            ("id", s("gen-1")),
            ("model", s("umans-deepseek-v4.1-flash-1017")),
            ("usageDetails", usage_details()),
        ],
    )]);

    // When
    let drafts = read(&reader);

    // Then
    assert_eq!(meta_str(&drafts[0], "model"), Some("umans-deepseek-v4.1-flash-1017"));
    assert_eq!(drafts[0].meta.get("usage"), Some(&usage_details()));
}

#[test]
fn generation_without_text_but_with_usage_is_an_empty_agent_message() {
    // Given
    let reader = create_reader(vec![with(
        generation("", &[("id", s("gen-tool-use"))]),
        &[("output", Value::Null), ("usageDetails", usage_details())],
    )]);

    // When
    let drafts = read(&reader);

    // Then
    let messages: Vec<(Option<&str>, &str)> = drafts
        .iter()
        .map(|d| (meta_str(d, "observation_id"), d.content.as_str()))
        .collect();
    assert_eq!(messages, vec![(Some("gen-tool-use"), "")]);
}

#[test]
fn generation_without_usage_details_records_no_usage() {
    // Given
    let reader = create_reader(vec![generation(
        "done",
        &[("id", s("gen-1")), ("usageDetails", Value::from(Object::new()))],
    )]);

    // When
    let drafts = read(&reader);

    // Then
    assert!(!drafts[0].meta.contains_key("usage"));
}

#[test]
fn generation_whose_usage_counts_no_token_records_no_usage() {
    // Given
    let mut total_only = Object::new();
    total_only.insert("total", 0.0);
    total_only.insert("input", 0.0);
    let reader = create_reader(vec![with(
        generation("", &[("id", s("gen-empty"))]),
        &[("output", Value::Null), ("usageDetails", Value::from(total_only))],
    )]);

    // When
    let drafts = read(&reader);

    // Then
    assert_eq!(drafts.len(), 0);
}
