//! The Datadog span client against a loopback fake of the export endpoint.

use std::collections::HashMap;

use super::fixtures::TempDir;
use super::fixtures::datadog_spans::{any_span, with};
use super::fixtures::fake_datadog_server::{FakeDatadogOptions, TEST_API_KEY, TEST_APP_KEY, start_fake_datadog};
use crate::adapters::datadog::span_client::{
    DatadogCredentialOptions, DatadogCredentials, DatadogSpanClient, resolve_datadog_credentials,
};
use crate::adapters::datadog::span_lister::{DatadogSpanLister, SpanQuery};
use crate::domain::source_errors::ReadError;
use crate::js::Value;

const MISSING: &str = "Datadog credentials missing — set DD_API_KEY and DD_APP_KEY (DD_SITE defaults to datadoghq.com) in the env, ~/.config/datadog/capture.env, or --datadog-env";

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn resolve(home: &TempDir, vars: &[(&str, &str)], env_file: Option<String>) -> Result<DatadogCredentials, ReadError> {
    resolve_datadog_credentials(&DatadogCredentialOptions {
        env: Some(env(vars)),
        env_file,
        home_dir: Some(home.path()),
    })
}

fn client_for(url: &str, home: &TempDir) -> DatadogSpanClient {
    DatadogSpanClient::with_options(DatadogCredentialOptions {
        env: Some(env(&[
            ("DD_SITE", url),
            ("DD_API_KEY", TEST_API_KEY),
            ("DD_APP_KEY", TEST_APP_KEY),
        ])),
        env_file: None,
        home_dir: Some(home.path()),
    })
}

fn spans(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| with(any_span(), &[("span_id", Value::from(format!("span-{i}")))]).to_json())
        .collect()
}

#[test]
fn keys_without_a_site_default_to_the_us1_api_host() {
    // Given
    let home = TempDir::new("dd-creds-");

    // When
    let credentials = resolve(&home, &[("DD_API_KEY", "a"), ("DD_APP_KEY", "b")], None);

    // Then
    assert_eq!(
        credentials,
        Ok(DatadogCredentials {
            host: "https://api.datadoghq.com".to_string(),
            api_key: "a".to_string(),
            app_key: "b".to_string(),
        })
    );
}

#[test]
fn the_environment_wins_over_the_env_file_then_the_default_file() {
    // Given
    let home = TempDir::new("dd-creds-");
    std::fs::create_dir_all(home.join(".config/datadog")).expect("dir");
    std::fs::write(
        home.join(".config/datadog/capture.env"),
        "DD_APP_KEY=from-default\nDD_SITE=datadoghq.com\n",
    )
    .expect("write");
    let file = home.join("dd.env");
    std::fs::write(&file, "export DD_API_KEY=\"from-file\"\nDD_SITE=datadoghq.eu\n").expect("write");

    // When
    let credentials = resolve(&home, &[("DD_SITE", "us5.datadoghq.com")], Some(file));

    // Then
    assert_eq!(
        credentials,
        Ok(DatadogCredentials {
            host: "https://api.us5.datadoghq.com".to_string(),
            api_key: "from-file".to_string(),
            app_key: "from-default".to_string(),
        })
    );
}

#[test]
fn a_missing_key_is_a_configuration_error_naming_the_variables() {
    // Given
    let home = TempDir::new("dd-creds-");

    // When
    let result = resolve(&home, &[("DD_API_KEY", "a"), ("DD_APP_KEY", " ")], None);

    // Then
    assert_eq!(result, Err(ReadError::SourceConfiguration(MISSING.to_string())));
}

#[test]
fn listing_follows_the_after_cursor_authenticated_with_both_keys() {
    // Given
    let home = TempDir::new("dd-client-");
    let server = start_fake_datadog(FakeDatadogOptions {
        spans: spans(5),
        page_size: Some(2),
        fail_with: None,
    });
    let client = client_for(&server.url, &home);

    // When
    let listed = client
        .list_spans(&SpanQuery {
            from: Some("2026-10-01T00:00:00.000Z".to_string()),
            ..SpanQuery::default()
        })
        .expect("listed");

    // Then
    let ids: Vec<&str> = listed.iter().filter_map(|s| s.get_str("span_id")).collect();
    assert_eq!(ids, vec!["span-0", "span-1", "span-2", "span-3", "span-4"]);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|r| r.authorized && r.path == "/api/v2/llm-obs/v1/spans/events")
    );
    let cursors: Vec<Option<&str>> = requests.iter().map(|r| r.param("page[cursor]")).collect();
    assert_eq!(cursors, vec![None, Some("page-2"), Some("page-4")]);
    assert_eq!(requests[0].param("filter[from]"), Some("2026-10-01T00:00:00.000Z"));
    assert_eq!(requests[0].param("page[limit]"), Some("500"));
}

#[test]
fn a_session_and_a_trace_are_sent_as_their_filters() {
    // Given
    let home = TempDir::new("dd-client-");
    let server = start_fake_datadog(FakeDatadogOptions::default());
    let client = client_for(&server.url, &home);

    // When
    client
        .list_spans(&SpanQuery {
            from: Some("now-15d".to_string()),
            session_id: Some("sess-1".to_string()),
            trace_id: Some("tr-1".to_string()),
        })
        .expect("listed");

    // Then
    let request = &server.requests()[0];
    assert_eq!(request.param("filter[from]"), Some("now-15d"));
    assert_eq!(request.param("filter[tag][session_id]"), Some("sess-1"));
    assert_eq!(request.param("filter[trace_id]"), Some("tr-1"));
}

#[test]
fn a_refused_request_is_an_access_error_naming_the_status_and_host_never_a_key() {
    // Given
    let home = TempDir::new("dd-client-");
    let server = start_fake_datadog(FakeDatadogOptions {
        fail_with: Some(403),
        ..FakeDatadogOptions::default()
    });

    // When
    let result = client_for(&server.url, &home).list_spans(&SpanQuery::default());

    // Then
    assert_eq!(
        result.err(),
        Some(ReadError::SourceAccess(format!("Datadog API 403 at {}", server.url)))
    );
}
