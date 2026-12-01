//! agent-blackbox: export every coding-agent conversation — from Claude Code,
//! Hermes, Warp, oz or Langfuse — as one chronological JSONL file each,
//! narrowed by time range, text or conversation.
//!
//! Ports & adapters: [`domain`] holds the pure models and rules, [`usecases`]
//! the export, [`adapters`] every source and the JSONL store, [`cli`] the
//! command line.

pub mod adapters;
pub mod cli;
pub mod domain;
pub mod format_run_report;
pub mod js;
pub mod usecases;

#[cfg(test)]
mod tests;
