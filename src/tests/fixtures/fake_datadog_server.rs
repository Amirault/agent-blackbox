//! A loopback stand-in for the Datadog LLM Observability export endpoint (never
//! the real API): serves `spans` (attributes) in pages of `page_size` behind
//! an opaque `meta.page.after` cursor, filtered by `filter[trace_id]` and
//! `filter[tag][session_id]` (the span's `session_id:` tag), or answers every request with `fail_with`. Also
//! included by the CLI integration tests.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

pub const TEST_API_KEY: &str = "test-api-key";
pub const TEST_APP_KEY: &str = "test-app-key";

/// One request the fake received.
#[derive(Clone, Debug, Default)]
pub struct RecordedRequest {
    pub path: String,
    pub query: Vec<(String, String)>,
    pub authorized: bool,
}

impl RecordedRequest {
    pub fn param(&self, key: &str) -> Option<&str> {
        self.query.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
pub struct FakeDatadogOptions {
    /// Span attributes as JSON object texts.
    pub spans: Vec<String>,
    /// Spans per page (default: all of them).
    pub page_size: Option<usize>,
    pub fail_with: Option<u16>,
}

pub struct FakeDatadogServer {
    pub url: String,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl FakeDatadogServer {
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

fn decode(component: &str) -> String {
    let bytes = component.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                out.push(u8::from_str_radix(&component[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn field(span: &str, key: &str) -> Option<String> {
    crate::js::json::parse(span)
        .ok()?
        .as_object()?
        .get_str(key)
        .map(str::to_string)
}

fn has_tag(span: &str, tag: &str) -> bool {
    crate::js::json::parse(span)
        .ok()
        .and_then(|v| v.as_object()?.get("tags")?.as_array().cloned())
        .is_some_and(|tags| tags.iter().any(|t| t.as_str() == Some(tag)))
}

pub fn start_fake_datadog(options: FakeDatadogOptions) -> FakeDatadogServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let url = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
    let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::default();
    let recorded = requests.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            let (mut api_key, mut app_key) = (String::new(), String::new());
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("dd-api-key") {
                        api_key = value.trim().to_string();
                    } else if name.eq_ignore_ascii_case("dd-application-key") {
                        app_key = value.trim().to_string();
                    }
                }
            }
            let target = request_line.split(' ').nth(1).unwrap_or("/").to_string();
            let (path, query_string) = target.split_once('?').unwrap_or((&target, ""));
            let request = RecordedRequest {
                path: path.to_string(),
                query: query_string
                    .split('&')
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let (k, v) = p.split_once('=').unwrap_or((p, ""));
                        (decode(k), decode(v))
                    })
                    .collect(),
                authorized: api_key == TEST_API_KEY && app_key == TEST_APP_KEY,
            };
            recorded.lock().expect("lock").push(request.clone());
            let (status, body) = if let Some(status) = options.fail_with {
                (status, "{\"errors\":[\"Forbidden\"]}".to_string())
            } else {
                let matching: Vec<&String> = options
                    .spans
                    .iter()
                    .filter(|s| {
                        request
                            .param("filter[trace_id]")
                            .is_none_or(|t| field(s, "trace_id").as_deref() == Some(t))
                            && request
                                .param("filter[tag][session_id]")
                                .is_none_or(|id| has_tag(s, &format!("session_id:{id}")))
                    })
                    .collect();
                let page_size = options.page_size.unwrap_or(matching.len().max(1));
                let offset: usize = request
                    .param("page[cursor]")
                    .and_then(|c| c.strip_prefix("page-"))
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                let next = offset + page_size;
                let page: Vec<String> = matching
                    .iter()
                    .skip(offset)
                    .take(page_size)
                    .map(|s| format!("{{\"type\":\"span\",\"attributes\":{s}}}"))
                    .collect();
                let after = if next < matching.len() {
                    format!("{{\"after\":\"page-{next}\"}}")
                } else {
                    "null".to_string()
                };
                (
                    200,
                    format!(
                        "{{\"data\":[{}],\"meta\":{{\"status\":\"done\",\"page\":{after}}}}}",
                        page.join(",")
                    ),
                )
            };
            let response = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    FakeDatadogServer { url, requests }
}
