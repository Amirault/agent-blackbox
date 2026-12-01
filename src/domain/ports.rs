//! Ports: what the use cases need from a source.

use super::models::{
    BundleSource, CaptureBundle, EventDraft, EventRecord, Label, SeedMatch, SessionFile, SessionHeader, SessionInfo,
    SkippedRow, js_display,
};
use super::ordered_map::OrderedMap;
use super::source_errors::ReadError;
use super::stamps::{parse_since_utc, parse_until_utc};

/// One stored session file found by a [`SessionStore`] scan.
#[derive(Clone, Debug)]
pub struct StoredSessionEntry {
    /// File basename without the `.jsonl` extension.
    pub file_name: String,
    /// Where the session is stored.
    pub path: String,
    pub header: SessionHeader,
}

/// What a [`SessionStore`] scan found for one run.
#[derive(Default)]
pub struct StoredSessions {
    pub by_cid: OrderedMap<String, StoredSessionEntry>,
    pub other_sources: OrderedMap<String, StoredSessionEntry>,
    pub warnings: Vec<String>,
}

impl StoredSessionEntry {
    /// The conflict of a run about to write a conversation stored by another source.
    pub fn source_mismatch(&self, source: BundleSource) -> String {
        format!(
            "session file source mismatch: file \"{}\" has source \"{}\", run requested \"{}\" — refusing to merge across sources",
            self.path,
            js_display(Some(&self.header.source)),
            source.as_str()
        )
    }
}

/// Store port: where session mode keeps one file per conversation.
pub trait SessionStore {
    /// Every stored session header; corrupt or duplicate files fail the run
    /// unless `no_merge`, where they become warnings.
    fn scan(&self, source: BundleSource, no_merge: bool) -> Result<StoredSessions, String>;
    /// One stored session with its events, for the decay-safe merge.
    fn load(&self, entry: &StoredSessionEntry) -> Result<SessionFile, String>;
    /// Write one session atomically; returns where it was stored.
    fn write(&self, header: &SessionHeader, events: &[EventRecord]) -> Result<String, String>;
}

/// Store port: where marker mode keeps one bundle per capture id.
pub trait BundleStore {
    /// Where the bundle of `capture_id` is (or would be) stored.
    fn location(&self, capture_id: &str) -> String;
    fn exists(&self, capture_id: &str) -> bool;
    /// The stored bundle; `Ok(None)` when there is none, `Err` when it is corrupt.
    fn load(&self, capture_id: &str) -> Result<Option<CaptureBundle>, String>;
    /// Write the bundle atomically; returns where it was stored.
    fn write(&self, bundle: &CaptureBundle) -> Result<String, String>;
}

/// What a [`ConversationReader`] returns for one capture id.
///
/// `label_by_cid` is the source-agnostic binding (conversation -> its label);
/// the use case classifies, time-orders, and tallies labels from it. The
/// `unbindable`/`collisions` anomaly fields are marker-specific (Warp); other
/// sources return empty lists.
#[derive(Clone, Debug)]
pub struct CaptureRead {
    pub source: BundleSource,
    pub label_by_cid: OrderedMap<String, Label>,
    pub drafts: Vec<EventDraft>,
    pub skipped: Vec<SkippedRow>,
    pub unbindable: Vec<SeedMatch>,
    pub collisions: Vec<SeedMatch>,
    /// Seeds bound via the ai_queries temporal-proximity fallback.
    pub heuristic_bindings: Vec<SeedMatch>,
}

/// Reader port: resolves one capture id's conversations and their events.
pub trait ConversationReader {
    fn read_capture(&self, capture_id: &str) -> Result<CaptureRead, ReadError>;
}

/// Options for [`SessionReader::read_sessions`].
#[derive(Clone, Debug, Default)]
pub struct ReadSessionsOptions {
    /// ISO-8601 date or datetime cutoff (validated by the CLI): only
    /// conversations whose last activity is at/after it are enumerated.
    pub since: Option<String>,
    /// ISO-8601 date or datetime bound (validated by the CLI): only
    /// conversations whose last activity is at/before it are enumerated; a
    /// bare date includes that whole day.
    pub until: Option<String>,
    /// Debug filter: enumerate exactly this one conversation (always gathered).
    pub conversation: Option<String>,
    /// Stored session headers by conversation id: a session whose stored
    /// `last_modified` equals the fresh stamp (raw string equality) is not gathered.
    pub stored_by_cid: OrderedMap<String, SessionHeader>,
}

impl ReadSessionsOptions {
    /// Whether `--since` or `--until` restricts the enumeration.
    pub fn has_activity_window(&self) -> bool {
        self.since.is_some() || self.until.is_some()
    }

    /// Whether a last activity (UTC epoch ms) falls inside `--since`/`--until`.
    pub fn admits_activity(&self, activity: f64) -> bool {
        self.admits_since(activity) && self.admits_until(activity)
    }

    /// Whether a last activity (UTC epoch ms) is at/before `--until`.
    pub fn admits_until(&self, activity: f64) -> bool {
        self.until
            .as_deref()
            .and_then(parse_until_utc)
            .is_none_or(|end| activity < end)
    }

    fn admits_since(&self, activity: f64) -> bool {
        self.since
            .as_deref()
            .and_then(parse_since_utc)
            .is_none_or(|cutoff| activity >= cutoff)
    }
}

/// What the reader gathered for one conversation.
#[derive(Clone, Debug)]
pub struct SessionGather {
    pub drafts: Vec<EventDraft>,
    pub skipped: Vec<SkippedRow>,
    /// The conversation's fresh source-native stamp (recorded in the header).
    pub last_modified: Option<String>,
    /// Who ran the conversation, when the source records it (Langfuse `userId`).
    pub user: Option<String>,
}

/// What [`SessionReader::read_sessions`] returns for the whole run.
#[derive(Clone, Debug)]
pub struct SessionsRead {
    pub source: BundleSource,
    /// Sessions enumerated in this run, after the since/conversation filters.
    pub sessions: Vec<SessionInfo>,
    /// Gathered events per conversation — only conversations that changed (or new).
    pub reads: OrderedMap<String, SessionGather>,
}

/// Reader port for the non-marker session mode (`--sessions`): enumerates
/// every conversation in the source and gathers events for the ones that
/// changed, inside one source snapshot.
pub trait SessionReader {
    fn read_sessions(&self, options: &ReadSessionsOptions) -> Result<SessionsRead, ReadError>;
}

/// Every source implements both reader ports.
pub trait Reader: ConversationReader + SessionReader {}
impl<T: ConversationReader + SessionReader> Reader for T {}
