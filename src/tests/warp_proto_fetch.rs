//! Warp protos: fetched once, checksum-checked, cached; parsed into a field table.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use super::fixtures::TempDir;
use crate::adapters::warp::proto_fetch::{ProtoFetcher, ProtoOrigin, load_table};
use crate::adapters::warp::proto_schema::Kind;

const TASK: &str = r#"edition = "2023";
package warp.multi_agent.v1;
option features.field_presence = IMPLICIT;
import "google/protobuf/timestamp.proto";
message Task {
  repeated Message messages = 5;
  reserved 2;
}
message Message {
  oneof message {
    ToolCall tool_call = 4;
  }
  message ToolCall {
    oneof tool {
      RunShellCommand run_shell_command = 2;
    }
    message RunShellCommand { string command = 1; }
  }
  google.protobuf.Timestamp timestamp = 9;
}
"#;

struct FakeFetcher {
    files: HashMap<String, String>,
    calls: RefCell<Vec<String>>,
}

impl ProtoFetcher for FakeFetcher {
    fn get(&self, url: &str) -> Result<String, String> {
        self.calls.borrow_mut().push(url.to_string());
        self.files
            .iter()
            .find(|(name, _)| url.ends_with(name.as_str()))
            .map(|(_, text)| text.clone())
            .ok_or_else(|| "connection refused".to_string())
    }
}

fn fetcher(files: &[(&str, &str)]) -> FakeFetcher {
    FakeFetcher {
        files: files
            .iter()
            .map(|(n, t)| ((*n).to_string(), (*t).to_string()))
            .collect(),
        calls: RefCell::new(Vec::new()),
    }
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

#[test]
fn the_table_names_nested_fields_and_their_oneof_variants() {
    // Given
    let cache = TempDir::new("warp-proto-");
    let pin = sha256(TASK);
    let fake = fetcher(&[("task.proto", TASK)]);
    let pins = [("task.proto", pin.as_str())];

    // When
    let table = load_table(&ProtoOrigin::Pinned {
        cache_dir: std::path::Path::new(&cache.path()),
        fetcher: &fake,
        pins: &pins,
    })
    .expect("table");

    // Then
    let messages = &table["warp.multi_agent.v1.Task"][&5];
    assert_eq!((messages.name.as_str(), messages.kind), ("messages", Kind::Message));
    assert_eq!(messages.child.as_deref(), Some("warp.multi_agent.v1.Message"));
    let tool_call = &table["warp.multi_agent.v1.Message"][&4];
    assert_eq!(tool_call.oneof.as_deref(), Some("message"));
    let command = &table["warp.multi_agent.v1.Message.ToolCall.RunShellCommand"][&1];
    assert_eq!((command.name.as_str(), command.kind), ("command", Kind::Leaf));
    assert!(table.contains_key("google.protobuf.Timestamp"));
}

#[test]
fn a_second_load_reads_the_cache_without_fetching() {
    // Given
    let cache = TempDir::new("warp-proto-");
    let pin = sha256(TASK);
    let pins = [("task.proto", pin.as_str())];
    let first = fetcher(&[("task.proto", TASK)]);
    let offline = fetcher(&[]);
    let origin = |fake: &FakeFetcher| {
        load_table(&ProtoOrigin::Pinned {
            cache_dir: std::path::Path::new(&cache.path()),
            fetcher: fake,
            pins: &pins,
        })
    };

    // When
    origin(&first).expect("first load");
    let second = origin(&offline);

    // Then
    assert_eq!(first.calls.borrow().len(), 1);
    assert!(second.is_ok(), "{second:?}");
    assert_eq!(offline.calls.borrow().len(), 0, "{:?}", offline.calls.borrow());
}

#[test]
fn a_file_whose_checksum_differs_from_its_pin_is_refused_and_not_cached() {
    // Given
    let cache = TempDir::new("warp-proto-");
    let pins = [(
        "task.proto",
        "0000000000000000000000000000000000000000000000000000000000000000",
    )];
    let tampered = fetcher(&[("task.proto", TASK)]);

    // When
    let result = load_table(&ProtoOrigin::Pinned {
        cache_dir: std::path::Path::new(&cache.path()),
        fetcher: &tampered,
        pins: &pins,
    });

    // Then
    let error = result.expect_err("refused");
    assert!(error.contains("task.proto: checksum mismatch"), "{error}");
    assert!(!std::path::Path::new(&cache.join("task.proto")).exists());
}

#[test]
fn an_unreachable_upstream_is_an_error_not_a_panic() {
    // Given
    let cache = TempDir::new("warp-proto-");
    let pin = sha256(TASK);
    let pins = [("task.proto", pin.as_str())];
    let offline = fetcher(&[]);

    // When
    let result = load_table(&ProtoOrigin::Pinned {
        cache_dir: std::path::Path::new(&cache.path()),
        fetcher: &offline,
        pins: &pins,
    });

    // Then
    assert_eq!(result.expect_err("offline"), "connection refused");
}

#[test]
fn a_malformed_proto_is_an_error_not_a_panic() {
    // Given — a truncated message
    let cache = TempDir::new("warp-proto-");
    let broken = "syntax = \"proto3\"; package warp.multi_agent.v1; message Task { string title = ";
    let pin = sha256(broken);
    let pins = [("task.proto", pin.as_str())];
    let fake = fetcher(&[("task.proto", broken)]);

    // When
    let result = load_table(&ProtoOrigin::Pinned {
        cache_dir: std::path::Path::new(&cache.path()),
        fetcher: &fake,
        pins: &pins,
    });

    // Then
    let error = result.expect_err("malformed");
    assert!(error.starts_with("task.proto:"), "{error}");
}
