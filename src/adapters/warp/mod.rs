//! Warp: the local `SQLite` DB, its protobuf task blobs and their compaction.

pub mod ansi;
pub mod collapse_deltas;
pub mod conversation_reader;
pub mod envelope_dedupe;
pub mod proto_fetch;
pub mod proto_parse;
pub mod proto_schema;
pub mod protobuf_walk;
pub mod readers;
pub mod schema_overlay;
pub mod sqlite_snapshot;
