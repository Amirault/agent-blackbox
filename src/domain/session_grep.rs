//! `--grep`: keep only the sessions whose event content contains a text.

use super::models::EventRecord;
use crate::js::Value;

/// The event kinds `--kind` accepts.
pub const EVENT_KINDS: [&str; 5] = ["query", "agent_message", "command", "tool_call", "tool_result"];

/// A case-insensitive text searched in the `content` of every event, or only
/// of the events of the given kinds (none given: every kind).
pub struct SessionGrep {
    needle: String,
    kinds: Vec<String>,
}

impl SessionGrep {
    pub fn new(text: &str, kinds: &[String]) -> Self {
        Self {
            needle: text.to_lowercase(),
            kinds: kinds.to_vec(),
        }
    }

    /// Whether any inspected event's content contains the text, ignoring case.
    pub fn matches(&self, events: &[EventRecord]) -> bool {
        events
            .iter()
            .filter(|event| self.inspects(event))
            .filter_map(|event| event.get("content"))
            .any(|content| content_text(content).to_lowercase().contains(&self.needle))
    }

    fn inspects(&self, event: &EventRecord) -> bool {
        self.kinds.is_empty()
            || event
                .get_str("kind")
                .is_some_and(|kind| self.kinds.iter().any(|k| k == kind))
    }
}

fn content_text(content: &Value) -> String {
    content.as_str().map_or_else(|| content.to_json(), str::to_string)
}
