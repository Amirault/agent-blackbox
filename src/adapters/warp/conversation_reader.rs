//! SessionReader backed by Warp's local SQLite DB.
//!
//! Enumerates conversations from the durable tables and reads every event of
//! the changed ones (queries, blocks, agent_tasks), all inside the read-only
//! snapshot the ConversationSource provides.

use crate::adapters::sqlite_readable_db::ReadableDb;
use crate::adapters::warp::readers::block_reader::read_blocks;
use crate::adapters::warp::readers::query_reader::read_queries;
use crate::adapters::warp::readers::task_reader::read_tasks;
use crate::domain::models::{SessionInfo, Source};
use crate::domain::ordered_map::OrderedMap;
use crate::domain::ports::{ReadSessionsOptions, SessionGather, SessionReader, SessionsRead};
use crate::domain::skip_unchanged::should_gather;
use crate::domain::source_errors::ReadError;
use crate::domain::stamps::parse_stamp_utc;

/// Warp snapshot port: owns the live Warp DB and hands out a read-only snapshot to run
/// work against. The snapshot is ephemeral and deleted once `f` returns.
pub trait ConversationSource {
    fn with_snapshot<T>(&self, f: impl FnOnce(&ReadableDb) -> Result<T, ReadError>) -> Result<T, ReadError>;
    /// Resolve the live DB path or fail with a clear error listing probed paths.
    fn resolve_live_db_path(&self) -> Result<String, ReadError>;
}

pub struct WarpConversationReader<S: ConversationSource> {
    source: S,
}

impl<S: ConversationSource> WarpConversationReader<S> {
    pub fn new(source: S) -> Self {
        Self { source }
    }
}

impl<S: ConversationSource> SessionReader for WarpConversationReader<S> {
    /// Enumerate every conversation and gather events
    /// for the ones that changed — all inside ONE snapshot.
    fn read_sessions(&self, options: &ReadSessionsOptions) -> Result<SessionsRead, ReadError> {
        self.source.with_snapshot(|db| {
            let mut selected = enumerate_sessions(db)?;
            if let Some(conversation) = &options.conversation {
                selected.retain(|s| &s.conversation_id == conversation);
            }
            // A stamp that cannot be parsed fails toward inclusion.
            selected.retain(|s| match &s.last_modified {
                None => true,
                Some(stamp) => parse_stamp_utc(stamp).is_none_or(|activity| options.admits_activity(activity)),
            });

            let mut reads = OrderedMap::new();
            for info in &selected {
                if !should_gather(info, options) {
                    continue;
                }
                let cid = vec![info.conversation_id.clone()];
                let (queries, blocks, tasks) = (read_queries(db, &cid)?, read_blocks(db, &cid)?, read_tasks(db, &cid)?);
                let mut drafts = queries.drafts;
                drafts.extend(blocks.drafts);
                drafts.extend(tasks.drafts);
                let mut skipped = queries.skipped;
                skipped.extend(blocks.skipped);
                skipped.extend(tasks.skipped);
                reads.insert(
                    info.conversation_id.clone(),
                    SessionGather {
                        drafts,
                        skipped,
                        last_modified: info.last_modified.clone(),
                        user: None,
                    },
                );
            }
            Ok(SessionsRead {
                source: Source::Warp,
                sessions: selected,
                reads,
            })
        })
    }
}

/// Every conversation with its last-activity stamp: the MAX over the
/// `agent_conversations`/`agent_tasks` tables, else — for a conversation Warp
/// has dropped from them — the latest `start_ts` of its prompts and commands,
/// so no exported history is left behind. Stamped sessions by stamp (tiebreak
/// on id), then unstamped ones.
fn enumerate_sessions(db: &ReadableDb) -> Result<Vec<SessionInfo>, ReadError> {
    let rows = db.all(
        "WITH agent AS (
         SELECT conversation_id, MAX(last_modified_at) AS last_modified
           FROM (
             SELECT conversation_id, last_modified_at FROM agent_conversations
             UNION ALL
             SELECT conversation_id, last_modified_at FROM agent_tasks
           )
          GROUP BY conversation_id
       ),
       trail AS (
         SELECT conversation_id, MAX(start_ts) AS last_modified
           FROM (
             SELECT conversation_id, start_ts FROM ai_queries WHERE trim(input) != '[]'
             UNION ALL
             SELECT CASE WHEN json_valid(ai_metadata) THEN json_extract(ai_metadata, '$.conversation_id') END,
                    start_ts
               FROM blocks
           )
          WHERE conversation_id IS NOT NULL AND conversation_id != ''
            AND conversation_id NOT IN (SELECT conversation_id FROM agent)
          GROUP BY conversation_id
       )
     SELECT conversation_id, last_modified FROM (
       SELECT conversation_id, last_modified FROM agent
       UNION ALL
       SELECT conversation_id, last_modified FROM trail
     )
     ORDER BY (last_modified IS NULL), last_modified, conversation_id",
        &[],
    )?;
    Ok(rows
        .iter()
        .map(|row| SessionInfo {
            conversation_id: row.get("conversation_id").text().unwrap_or_else(|| "null".to_string()),
            last_modified: row.get("last_modified").text(),
        })
        .collect())
}
