//! Adapters: one session reader per source, the JSONL session store, and the
//! helpers several sources share (read-only `SQLite`, compaction, parallel map).

pub mod claude_code;
pub mod compact;
pub mod datadog;
pub mod env_file;
pub mod hermes;
pub mod jsonl;
pub mod langfuse;
pub mod oz;
pub mod parallel;
pub mod sqlite_readable_db;
pub mod warp;
