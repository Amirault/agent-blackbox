//! CLI -> client -> loopback LLM Observability export endpoint -> sink, and the
//! default store `capture.sh` picks for `--source datadog`.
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

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use common::{CliResult, run_cli};
use fixtures::TempDir;
use fixtures::datadog_spans::{agent_root, llm_call, tool_call};
use fixtures::fake_datadog_server::{FakeDatadogOptions, TEST_API_KEY, TEST_APP_KEY, start_fake_datadog};
use js::{Object, Value, date, path};

const MISSING_CREDENTIALS_ERROR: &str = "error: Datadog credentials missing — set DD_API_KEY and DD_APP_KEY (DD_SITE defaults to datadoghq.com) in the env, ~/.config/datadog/capture.env, or --datadog-env\n";

fn s(value: &str) -> Value {
    Value::from(value)
}

/// One recent session: a prompt, a tool call and an answer.
fn recent_session() -> Vec<String> {
    let now = date::now_ms() * 1e6;
    let at = |seconds: f64| Value::from(now + seconds * 1e9);
    [
        agent_root("fix the cart", &[("span_id", s("root")), ("start_ns", at(0.0))]),
        tool_call(
            "Bash",
            "git status",
            "clean",
            &[("span_id", s("tool")), ("start_ns", at(1.0))],
        ),
        llm_call("done", &[("span_id", s("llm")), ("start_ns", at(2.0))]),
    ]
    .iter()
    .map(Object::to_json)
    .collect()
}

fn run(tmp: &TempDir, args: &[&str], env: &[(&str, &str)]) -> CliResult {
    let home = tmp.path();
    let mut all = vec![("HOME", home.as_str())];
    all.extend_from_slice(env);
    run_cli(args, &home, &all)
}

#[test]
fn export_writes_the_session_read_from_the_export_endpoint() {
    // Given
    let tmp = TempDir::new("dd-e2e-");
    let store = tmp.join("store");
    let server = start_fake_datadog(FakeDatadogOptions {
        spans: recent_session(),
        ..FakeDatadogOptions::default()
    });

    // When
    let result = run(
        &tmp,
        &["--source", "datadog", "--out", &store],
        &[
            ("DD_SITE", &server.url),
            ("DD_API_KEY", TEST_API_KEY),
            ("DD_APP_KEY", TEST_APP_KEY),
        ],
    );

    // Then
    assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
    assert!(server.requests().iter().all(|r| r.authorized));
    let file = std::fs::read_to_string(path::join(&[&store, "sessions", "sess-1.jsonl"])).expect("session file");
    let lines: Vec<Object> = file
        .lines()
        .map(|l| js::json::parse(l).expect("json").as_object().expect("object").clone())
        .collect();
    assert_eq!(lines[0].get_str("source"), Some("datadog"));
    let events: Vec<(&str, &str)> = lines[1..]
        .iter()
        .map(|e| (e.get_str("kind").unwrap_or(""), e.get_str("content").unwrap_or("")))
        .collect();
    assert_eq!(
        events,
        vec![
            ("query", "fix the cart"),
            ("tool_call", "git status"),
            ("tool_result", "clean"),
            ("agent_message", "done")
        ]
    );
}

#[test]
fn export_without_the_application_key_exits_2_and_never_prints_the_api_key() {
    // Given
    let tmp = TempDir::new("dd-e2e-");
    let store = tmp.join("store");

    // When
    let result = run(
        &tmp,
        &["--source", "datadog", "--out", &store],
        &[("DD_API_KEY", TEST_API_KEY)],
    );

    // Then
    assert_eq!(result.exit_code, 2);
    assert_eq!(result.stderr, MISSING_CREDENTIALS_ERROR);
    assert!(!result.stdout.contains(TEST_API_KEY));
}

#[test]
fn capture_sh_with_source_datadog_defaults_to_the_datadog_sub_store() {
    // Given — a copy of capture.sh outside any git checkout, and a binary printing its arguments
    let tmp = TempDir::new("dd-e2e-");
    let script = tmp.join("capture.sh");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/capture.sh"), &script).expect("copy capture.sh");
    let bin = tmp.join("print-args");
    std::fs::write(&bin, "#!/bin/sh\nprintf \"%s\\n\" \"$@\"\n").expect("write fake binary");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let project = std::fs::canonicalize(&tmp.0)
        .expect("realpath")
        .to_string_lossy()
        .into_owned();

    // When
    let output = Command::new("/bin/bash")
        .arg(&script)
        .args(["--source", "datadog"])
        .current_dir(&project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", tmp.path())
        .env("AGENT_BLACKBOX_BIN", &bin)
        .output()
        .expect("run capture.sh");

    // Then
    let stdout = String::from_utf8_lossy(&output.stdout);
    let args: Vec<&str> = stdout.lines().collect();
    let expected = path::join(&[&project, ".agent-blackbox", "datadog"]);
    assert_eq!(args[args.len().saturating_sub(2)..], ["--out", expected.as_str()]);
}
