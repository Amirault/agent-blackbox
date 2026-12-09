//! Port of `hermesConversationReader.test.ts` (CLI cases): the DB path and the source list.
//!
//! Test code may assert, as the strict Rust standard allows for tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::indexing_slicing,
    clippy::string_slice
)]

use agent_blackbox::{adapters, domain, js};
mod common;
#[path = "../src/tests/fixtures/mod.rs"]
mod fixtures;
#[path = "../src/tests/hermes_fixture.rs"]
mod hermes_fixture;

use fixtures::TempDir;
use hermes_fixture::{SessionOptions, create_hermes_db, read_jsonl, seed_session, seed_text};

// Keep the crate-root re-exports the shared fixtures resolve through.
#[allow(unused_imports)]
use {adapters as _, domain as _, js as _};

fn run_cli(args: &[&str], temp: &TempDir, env: &[(&str, &str)]) -> common::CliResult {
    let home = temp.join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let mut all_env = vec![("NO_COLOR", "1"), ("HOME", home.as_str())];
    all_env.extend_from_slice(env);
    common::run_cli(args, &temp.path(), &all_env)
}

/// TS resolved the default DB path in-process under a stubbed `HERMES_HOME`;
/// Rust cannot mutate its own environment, so the CLI runs with it set: the
/// trimmed home's `state.db` is read, and an explicit `--hermes-db-path` wins.
#[test]
fn given_hermes_home_and_an_explicit_override_when_resolving_the_db_should_trim_home_and_prefer_override() {
    // Given
    let temp = TempDir::new("capture-hermes-test-");
    let db_path = temp.join("state.db");
    let db = create_hermes_db(&db_path, "delete");
    seed_session(&db, "home-session", SessionOptions::default());
    seed_text(&db, "home-session", "from HERMES_HOME", 1_784_000_001.0);
    drop(db);
    let padded_home = format!("  {}  ", temp.path());
    let output_dir = temp.join("out");

    // When
    let from_home = run_cli(
        &["--source", "hermes", "--out", &output_dir],
        &temp,
        &[("HERMES_HOME", &padded_home)],
    );
    let overridden = run_cli(
        &[
            "--source",
            "hermes",
            "--hermes-db-path",
            "/override/state.db",
            "--out",
            &temp.join("override-out"),
        ],
        &temp,
        &[("HERMES_HOME", &padded_home)],
    );

    // Then
    assert_eq!(from_home.exit_code, 0, "stderr: {}", from_home.stderr);
    let lines = read_jsonl(&format!("{output_dir}/sessions/home-session.jsonl"));
    assert!(
        lines[1..]
            .iter()
            .any(|line| line.get_str("content") == Some("from HERMES_HOME"))
    );
    assert_ne!(overridden.exit_code, 0);
    assert!(
        overridden.stderr.contains("\"/override/state.db\""),
        "stderr: {}",
        overridden.stderr
    );
}

#[test]
fn given_an_unknown_source_when_the_cli_runs_should_list_hermes_without_changing_usage_exit_code() {
    // Given / When
    let temp = TempDir::new("capture-hermes-test-");
    let result = run_cli(&["--source", "unknown"], &temp, &[]);

    // Then
    assert_eq!(result.exit_code, 2);
    assert!(
        result
            .stderr
            .contains(r#""warp", "claude-code", "hermes", "langfuse", "datadog", or "oz""#),
        "stderr: {}",
        result.stderr
    );
}
