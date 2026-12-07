//! Sessions of a Langfuse project, read-only.
//!
//! A conversation is the `sessionId` of a trace, else its `traceId`. The
//! client is injected, so the reader never touches the network.

use std::collections::{HashMap, HashSet};

use crate::adapters::langfuse::observation_lister::{LangfuseObservation, LangfuseObservationLister, ObservationQuery};
use crate::adapters::parallel::parallel_map_with;
use crate::domain::merge_events::stable_sort_by;
use crate::domain::models::{EventDraft, EventKind, Role, SessionInfo, Source};
use crate::domain::ordered_map::OrderedMap;
use crate::domain::ports::{ReadSessionsOptions, SessionGather, SessionReader, SessionsRead};
use crate::domain::skip_unchanged::should_gather;
use crate::domain::source_errors::ReadError;
use crate::domain::stamps::parse_since_utc;
use crate::js::string::locale_compare;
use crate::js::{Object, Value, date, json};

const TOOL_TYPES: [&str; 2] = ["TOOL", "SPAN"];
const SHELL_TOOLS: [&str; 3] = ["terminal", "run_shell_command", "Bash"];

/// Sessions fetched at once: the API answers slowly, the CPU work is small.
const REQUESTS_IN_FLIGHT: usize = 8;
/// Observations per page of the v2 endpoint (`limit`).
const PAGE_SIZE: usize = 1000;
/// A content page costs about this many trace requests (bodies are larger).
const CONTENT_PAGE_COST: usize = 2;

/// The observations of the traces read whole by the content pass, by trace id.
type TraceContent = HashMap<String, Vec<LangfuseObservation>>;

pub struct LangfuseConversationReader<C: LangfuseObservationLister> {
    client: C,
}

impl<C: LangfuseObservationLister> LangfuseConversationReader<C> {
    pub fn new(client: C) -> Self {
        Self { client }
    }

    /// A trace whose root started before the cutoff looks up its root, so it
    /// joins its session instead of becoming a session-less trace of its own.
    fn session_roots_of_cut_traces(
        &self,
        activity: &[LangfuseObservation],
    ) -> Result<Vec<LangfuseObservation>, ReadError> {
        let resolved: HashSet<&str> = trace_ids_in(
            activity
                .iter()
                .filter(|o| is_root(o) || truthy_str(o, "sessionId").is_some()),
        )
        .collect();
        let mut cut: Vec<&str> = Vec::new();
        for trace_id in trace_ids_in(activity.iter()) {
            if !resolved.contains(trace_id) && !cut.contains(&trace_id) {
                cut.push(trace_id);
            }
        }
        let mut roots = Vec::new();
        for trace_id in cut {
            let trace = self.client.list_activity(&ObservationQuery {
                trace_id: Some(trace_id.to_string()),
                ..Default::default()
            })?;
            roots.extend(trace.into_iter().filter(|o| truthy_str(o, "sessionId").is_some()));
        }
        Ok(roots)
    }

    fn gather_group(
        &self,
        group: &ConversationGroup,
        windowed: bool,
        content: Option<&TraceContent>,
    ) -> Result<SessionGather, ReadError> {
        let mut observations = Vec::new();
        for trace_id in self.trace_ids_of(group, windowed)? {
            if let Some(read) = content.and_then(|c| c.get(&trace_id)) {
                observations.extend(read.iter().cloned());
                continue;
            }
            observations.extend(self.client.list_observations(&ObservationQuery {
                trace_id: Some(trace_id),
                ..Default::default()
            })?);
        }
        let cid = group.info.conversation_id.clone();
        Ok(SessionGather {
            drafts: drafts_from_observations(&observations, &|_| cid.clone())?,
            skipped: vec![],
            last_modified: group.info.last_modified.clone(),
            user: observations
                .iter()
                .find_map(|o| truthy_str(o, "userId"))
                .map(str::to_string),
        })
    }

    /// The activity of one conversation, without listing the whole project:
    /// a session's roots name its traces; an id that names no session is a trace.
    fn activity_of_one(&self, conversation: &str) -> Result<Vec<LangfuseObservation>, ReadError> {
        let roots = self.client.list_activity(&ObservationQuery {
            session_id: Some(conversation.to_string()),
            ..Default::default()
        })?;
        let trace_ids: Vec<String> = if roots.is_empty() {
            vec![conversation.to_string()]
        } else {
            trace_ids_in(roots.iter()).map(str::to_string).collect()
        };
        let mut activity = Vec::new();
        for trace_id in trace_ids {
            activity.extend(self.client.list_activity(&ObservationQuery {
                trace_id: Some(trace_id),
                ..Default::default()
            })?);
        }
        Ok(activity)
    }

    /// A windowed activity pass only sees a session's recent traces: its roots name them all.
    fn trace_ids_of(&self, group: &ConversationGroup, windowed: bool) -> Result<Vec<String>, ReadError> {
        if !windowed || !group.is_session {
            return Ok(group.trace_ids.clone());
        }
        let roots = self.client.list_activity(&ObservationQuery {
            session_id: Some(group.info.conversation_id.clone()),
            ..Default::default()
        })?;
        let mut ids: Vec<String> = Vec::new();
        for id in trace_ids_in(roots.iter())
            .map(str::to_string)
            .chain(group.trace_ids.iter().cloned())
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

impl<C: LangfuseObservationLister + Sync> SessionReader for LangfuseConversationReader<C> {
    /// One content-less pass enumerates the conversations active at/after
    /// `--since` (every trace of a session is one group, stamped with the
    /// latest `updatedAt`); only the changed groups are then fetched, trace by
    /// trace.
    fn read_sessions(&self, options: &ReadSessionsOptions) -> Result<SessionsRead, ReadError> {
        let cutoff = options.since.as_deref().and_then(parse_since_utc);
        let query = match cutoff {
            None => ObservationQuery::default(),
            Some(cutoff) => ObservationQuery {
                from_start_time: Some(
                    date::to_iso_string(cutoff).ok_or_else(|| ReadError::Other("Invalid time value".to_string()))?,
                ),
                ..Default::default()
            },
        };
        let mut activity_len = 0;
        let mut groups = if let Some(conversation) = &options.conversation {
            let activity = self.activity_of_one(conversation)?;
            let mut groups = group_by_conversation(&activity)?;
            groups.retain(|g| {
                &g.info.conversation_id == conversation
                    && g.info
                        .last_modified
                        .as_ref()
                        .is_none_or(|s| options.admits_activity(date::parse(s)))
            });
            groups
        } else {
            let mut activity = self.client.list_activity(&query)?;
            activity_len = activity.len();
            if cutoff.is_some() {
                let roots = self.session_roots_of_cut_traces(&activity)?;
                activity.extend(roots);
            }
            group_by_conversation(&activity)?
        };
        groups.retain(|g| {
            g.info
                .last_modified
                .as_ref()
                .is_none_or(|s| options.admits_until(date::parse(s)))
        });
        let windowed = cutoff.is_some() && options.conversation.is_none();
        let changed: Vec<&ConversationGroup> = groups.iter().filter(|g| should_gather(&g.info, options)).collect();
        let content = if options.conversation.is_none() && content_pass_pays_off(&changed, activity_len) {
            Some(complete_traces(self.client.list_observations(&query)?, &changed))
        } else {
            None
        };
        let gathered = parallel_map_with(REQUESTS_IN_FLIGHT, &changed, |group| {
            self.gather_group(group, windowed, content.as_ref())
        });
        let mut reads = OrderedMap::new();
        for (group, gather) in changed.iter().zip(gathered) {
            reads.insert(group.info.conversation_id.clone(), gather?);
        }
        Ok(SessionsRead {
            source: Source::Langfuse,
            sessions: groups.into_iter().map(|g| g.info).collect(),
            reads,
        })
    }
}

struct ConversationGroup {
    info: SessionInfo,
    trace_ids: Vec<String>,
    is_session: bool,
}

/// A string field that is present and non-empty (JavaScript truthiness).
fn truthy_str<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get_str(key).filter(|s| !s.is_empty())
}

fn trace_id(o: &Object) -> Option<&str> {
    o.get_str("traceId")
}

fn trace_ids_in<'a>(observations: impl Iterator<Item = &'a LangfuseObservation>) -> impl Iterator<Item = &'a str> {
    observations.filter_map(trace_id)
}

/// One content listing of the window (its pages, each worth a few trace
/// requests) against one request per trace of the changed conversations: a
/// first export reads the window once, a re-run with few changes goes trace by
/// trace.
fn content_pass_pays_off(changed: &[&ConversationGroup], activity_len: usize) -> bool {
    let trace_requests: usize = changed.iter().map(|g| g.trace_ids.len()).sum();
    let pages = activity_len.div_ceil(PAGE_SIZE).max(1);
    trace_requests > pages * CONTENT_PAGE_COST
}

/// The window's observations of the changed conversations' traces, kept only
/// for a trace whose root is in the window: its children start after it, so
/// the window holds the whole trace. A trace cut by the window is read alone.
fn complete_traces(observations: Vec<LangfuseObservation>, changed: &[&ConversationGroup]) -> TraceContent {
    let wanted: HashSet<&str> = changed
        .iter()
        .flat_map(|g| g.trace_ids.iter().map(String::as_str))
        .collect();
    let mut rooted: HashSet<String> = HashSet::new();
    let mut by_trace = TraceContent::new();
    for observation in observations {
        let Some(id) = trace_id(&observation)
            .filter(|t| wanted.contains(t))
            .map(str::to_string)
        else {
            continue;
        };
        if is_root(&observation) {
            rooted.insert(id.clone());
        }
        by_trace.entry(id).or_default().push(observation);
    }
    by_trace.retain(|id, _| rooted.contains(id));
    by_trace
}

/// Activity → one group per conversation, its traces and its latest `updatedAt`.
fn group_by_conversation(activity: &[LangfuseObservation]) -> Result<Vec<ConversationGroup>, ReadError> {
    let conversation_of = conversations_of(activity);
    let mut groups: OrderedMap<String, (Vec<String>, Option<f64>, bool)> = OrderedMap::new();
    for observation in activity {
        let cid = conversation_of(observation);
        let group = groups.entry_or_insert_with(cid.clone(), || (Vec::new(), None, false));
        if let Some(trace_id) = trace_id(observation)
            && !group.0.iter().any(|t| t == trace_id)
        {
            group.0.push(trace_id.to_string());
        }
        if observation.get_str("sessionId") == Some(cid.as_str()) {
            group.2 = true;
        }
        let updated_at = truthy_str(observation, "updatedAt").map_or(f64::NAN, date::parse);
        if !updated_at.is_nan() {
            group.1 = Some(group.1.unwrap_or(updated_at).max(updated_at));
        }
    }
    let mut out = Vec::new();
    for (cid, (trace_ids, latest, is_session)) in groups.into_entries() {
        let last_modified = match latest {
            None => None,
            Some(ms) => {
                Some(date::to_iso_string(ms).ok_or_else(|| ReadError::Other("Invalid time value".to_string()))?)
            }
        };
        out.push(ConversationGroup {
            info: SessionInfo {
                conversation_id: cid,
                last_modified,
            },
            trace_ids,
            is_session,
        });
    }
    stable_sort_by(&mut out, |a, b| {
        locale_compare(&a.info.conversation_id, &b.info.conversation_id)
    });
    Ok(out)
}

/// Langfuse v2 returns `sessionId` only on the observation that carries the
/// session (usually the trace root), so the session is resolved per trace:
/// any non-empty `sessionId` of the trace, else its `traceId`.
fn conversations_of(observations: &[LangfuseObservation]) -> impl Fn(&LangfuseObservation) -> String + use<> {
    let mut session_by_trace: HashMap<String, String> = HashMap::new();
    for observation in observations {
        if let (Some(trace_id), Some(session_id)) = (trace_id(observation), truthy_str(observation, "sessionId")) {
            session_by_trace.insert(trace_id.to_string(), session_id.to_string());
        }
    }
    move |observation| {
        trace_id(observation)
            .and_then(|t| session_by_trace.get(t).filter(|s| !s.is_empty()).cloned())
            .or_else(|| truthy_str(observation, "sessionId").map(str::to_string))
            .or_else(|| truthy_str(observation, "traceId").map(str::to_string))
            .unwrap_or_else(|| crate::domain::models::js_display(observation.get("id")))
    }
}

fn start_time_ms(o: &Object) -> f64 {
    o.get_str("startTime").map_or(f64::NAN, date::parse)
}

/// Observations → events: a root observation's input is the `query`, a
/// `GENERATION` output an `agent_message`, a `TOOL`/`SPAN` input a
/// `tool_call` and its output a `tool_result` (both carry the observation id as
/// `tool_call_id`). Inputs are stamped at `startTime`, outputs at `endTime`
/// (else `startTime`).
fn drafts_from_observations(
    observations: &[LangfuseObservation],
    conversation_of: &dyn Fn(&LangfuseObservation) -> String,
) -> Result<Vec<EventDraft>, ReadError> {
    let agent_by_trace = agents_by_trace(observations);
    let invalid = || ReadError::Other("Invalid time value".to_string());
    let mut drafts = Vec::new();
    for observation in observations {
        let cid = conversation_of(observation);
        let started = date::to_iso_string(start_time_ms(observation)).ok_or_else(invalid)?;
        let end = match observation.get("endTime") {
            None | Some(Value::Null) => observation.get("startTime"),
            some => some,
        };
        let ended =
            date::to_iso_string(end.and_then(Value::as_str).map_or(f64::NAN, date::parse)).ok_or_else(invalid)?;

        let mut meta = Object::new();
        meta.insert("observation_id", observation.get("id").cloned().unwrap_or(Value::Null));
        meta.insert(
            "observation_type",
            observation.get("type").cloned().unwrap_or(Value::Null),
        );
        meta.insert("trace_id", observation.get("traceId").cloned().unwrap_or(Value::Null));
        if let Some(agent) = trace_id(observation).and_then(|t| agent_by_trace.get(t)) {
            meta.insert("session_source", agent.as_str());
        }
        let meta: Object = meta
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let mut event = |ts: &str, role: Role, kind: EventKind, content: Option<String>, extra: &Object| {
            let Some(content) = content.filter(|c| !c.is_empty() || extra.contains_key("usage")) else {
                return;
            };
            let mut event_meta = meta.clone();
            for (k, v) in extra.iter() {
                event_meta.insert(k.as_str(), v.clone());
            }
            drafts.push(EventDraft {
                conversation_id: cid.clone(),
                ts: ts.to_string(),
                role,
                kind,
                content,
                meta: event_meta,
            });
        };
        let none = Object::new();
        let kind = observation.get_str("type");
        if is_root(observation) {
            event(
                &started,
                Role::User,
                EventKind::Query,
                text_of(observation.get("input")),
                &none,
            );
            continue;
        }
        if kind == Some("GENERATION") {
            let usage = usage_of(observation);
            let text = text_of(observation.get("output"));
            let content = if usage.contains_key("usage") {
                Some(text.unwrap_or_default())
            } else {
                text
            };
            event(&ended, Role::Assistant, EventKind::AgentMessage, content, &usage);
            continue;
        }
        if !kind.is_some_and(|k| TOOL_TYPES.contains(&k)) {
            continue;
        }
        let mut tool = Object::new();
        for (key, value) in [
            ("tool", observation.get("name")),
            ("tool_call_id", observation.get("id")),
        ] {
            if let Some(value) = value.filter(|v| !v.is_null()) {
                tool.insert(key, value.clone());
            }
        }
        let call = command_of(observation).or_else(|| text_of(observation.get("input")));
        event(&started, Role::Assistant, EventKind::ToolCall, call, &tool);
        event(
            &ended,
            Role::Tool,
            EventKind::ToolResult,
            text_of(observation.get("output")),
            &tool,
        );
    }
    Ok(drafts)
}

/// The `model` and `usage` (its `usageDetails`) of a `GENERATION`, each only
/// when Langfuse recorded it: a generation with usage is kept even without text.
fn usage_of(observation: &Object) -> Object {
    let mut usage = Object::new();
    if let Some(model) = observation.get_str("model").filter(|m| !m.is_empty()) {
        usage.insert("model", model);
    }
    if let Some(details) = observation
        .get("usageDetails")
        .and_then(Value::as_object)
        .filter(|d| counts_tokens(d))
    {
        usage.insert("usage", Value::from(details.clone()));
    }
    usage
}

/// Whether usage details count at least one token beyond their `total`.
fn counts_tokens(details: &Object) -> bool {
    details
        .iter()
        .any(|(key, value)| key != "total" && matches!(value, Value::Number(n) if *n > 0.0))
}

/// The agent each trace names in its metadata (`agent` on the trace's root observation).
fn agents_by_trace(observations: &[LangfuseObservation]) -> HashMap<String, String> {
    let mut agents = HashMap::new();
    for observation in observations {
        let agent = observation
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get_str("agent"));
        if let (true, Some(trace_id), Some(agent)) = (is_root(observation), trace_id(observation), agent) {
            agents.insert(trace_id.to_string(), agent.to_string());
        }
    }
    agents
}

/// `isRootObservation ?? parentObservationId === null`.
fn is_root(observation: &Object) -> bool {
    match observation.get("isRootObservation") {
        None | Some(Value::Null) => matches!(observation.get("parentObservationId"), Some(Value::Null)),
        Some(Value::Bool(b)) => *b,
        Some(other) => {
            !matches!(other, Value::Number(n) if *n == 0.0 || n.is_nan())
                && !matches!(other, Value::String(s) if s.is_empty())
        }
    }
}

/// The shell command of a tool observation whose input is `{"command": "…"}`.
fn command_of(observation: &Object) -> Option<String> {
    let name = observation.get_str("name").unwrap_or("");
    if !SHELL_TOOLS.contains(&name) {
        return None;
    }
    match parse_json(observation.get("input")?) {
        Value::Object(input) => input.get_str("command").map(str::to_string),
        _ => None,
    }
}

/// Event text of a raw v2 payload: a JSON string is unwrapped, anything else kept raw.
fn text_of(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match parse_json(&Value::String(s.clone())) {
            Value::String(parsed) => Some(parsed),
            _ => Some(s.clone()),
        },
        Some(other) => Some(other.to_json()),
    }
}

fn parse_json(value: &Value) -> Value {
    match value {
        Value::String(s) => json::parse(s).unwrap_or_else(|_| value.clone()),
        other => other.clone(),
    }
}
