//! `--grep`: keep only the sessions whose event content contains a text.

use super::models::EventRecord;
use crate::js::Value;

/// A case-insensitive text searched in every event's `content`.
pub struct SessionGrep {
    needle: String,
}

impl SessionGrep {
    pub fn new(text: &str) -> Self {
        Self {
            needle: text.to_lowercase(),
        }
    }

    /// Whether any event's content contains the text, ignoring case.
    pub fn matches(&self, events: &[EventRecord]) -> bool {
        events
            .iter()
            .filter_map(|event| event.get("content"))
            .any(|content| content_text(content).to_lowercase().contains(&self.needle))
    }
}

fn content_text(content: &Value) -> String {
    content.as_str().map_or_else(|| content.to_json(), str::to_string)
}
