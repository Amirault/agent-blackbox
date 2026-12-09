//! Synthetic LLM Observability spans, as the `attributes` of the export API.

#![allow(dead_code)]

use crate::js::{Object, Value, date};

/// Nanoseconds since the epoch of an ISO-8601 instant.
pub fn ns(iso: &str) -> f64 {
    date::parse(iso) * 1_000_000.0
}

/// An `{ "value": text }` input or output.
pub fn io(text: &str) -> Value {
    let mut io = Object::new();
    io.insert("value", text);
    Value::from(io)
}

/// Tags naming the span's session, as LLM Observability records it.
pub fn session_tags(session_id: &str) -> Value {
    Value::Array(vec![
        Value::from("ml_app:agent"),
        Value::from(format!("session_id:{session_id}")),
    ])
}

/// The base span every helper starts from: a child `task` of session `sess-1`.
pub fn any_span() -> Object {
    let mut o = Object::new();
    o.insert("span_id", "span-any");
    o.insert("trace_id", "tr-any");
    o.insert("parent_id", "span-root");
    o.insert("session_id", Value::Null);
    o.insert("tags", session_tags("sess-1"));
    o.insert("name", "step");
    o.insert("span_kind", "task");
    o.insert("ml_app", "agent");
    o.insert("status", "ok");
    o.insert("start_ns", ns("2026-10-19T09:00:00.000Z"));
    o.insert("duration", 1_000_000_000.0);
    o
}

/// Apply `overrides` (`{...base, ...overrides}`).
pub fn with(mut base: Object, overrides: &[(&str, Value)]) -> Object {
    for (k, v) in overrides {
        base.insert(*k, v.clone());
    }
    base
}

/// The root `agent` span of a trace, carrying the user's prompt as input.
pub fn agent_root(prompt: &str, overrides: &[(&str, Value)]) -> Object {
    let base = with(
        any_span(),
        &[
            ("span_kind", "agent".into()),
            ("name", "agent-run".into()),
            ("parent_id", "undefined".into()),
            ("input", io(prompt)),
        ],
    );
    with(base, overrides)
}

/// An `llm` span whose output is one assistant message.
pub fn llm_call(text: &str, overrides: &[(&str, Value)]) -> Object {
    let mut message = Object::new();
    message.insert("role", "assistant");
    message.insert("content", text);
    let mut output = Object::new();
    output.insert("messages", Value::Array(vec![Value::from(message)]));
    let base = with(
        any_span(),
        &[
            ("span_kind", "llm".into()),
            ("name", "llm".into()),
            ("model_name", "claude-opus-5-5".into()),
            ("output", Value::from(output)),
        ],
    );
    with(base, overrides)
}

/// A `tool` span: its input is the call, its output the result.
pub fn tool_call(name: &str, input: &str, output: &str, overrides: &[(&str, Value)]) -> Object {
    let base = with(
        any_span(),
        &[
            ("span_kind", "tool".into()),
            ("name", name.into()),
            ("input", io(input)),
            ("output", io(output)),
        ],
    );
    with(base, overrides)
}
