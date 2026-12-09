//! What the Datadog reader needs from the LLM Observability export API.
//!
//! A span is the `attributes` object of one `GET /api/v2/llm-obs/v1/spans/events`
//! result. The fields used: `span_id`, `trace_id`, `parent_id`, `session_id`,
//! `tags` (`key:value` strings), `name`, `span_kind`, `ml_app`, `status`,
//! `start_ns`, `duration` (nanoseconds), `input`, `output` (`value` and
//! `messages`), `metadata`, `metrics`, `model_name`.

use crate::domain::source_errors::ReadError;
use crate::js::Object;

/// The attributes of one LLM Observability span.
pub type DatadogSpan = Object;

/// Filters of one listing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpanQuery {
    /// ISO-8601 or date math: only spans started at/after it (none: the retention window).
    pub from: Option<String>,
    /// Only the spans tagged with this session.
    pub session_id: Option<String>,
    /// Only the spans of this trace.
    pub trace_id: Option<String>,
}

/// Every span matching the query, all pages.
pub trait DatadogSpanLister {
    fn list_spans(&self, query: &SpanQuery) -> Result<Vec<DatadogSpan>, ReadError>;
}
