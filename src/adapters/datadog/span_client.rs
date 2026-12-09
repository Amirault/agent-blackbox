//! The Datadog LLM Observability export API, read-only, over HTTP.
//!
//! `GET <api host>/api/v2/llm-obs/v1/spans/events` with the `DD-API-KEY` and
//! `DD-APPLICATION-KEY` headers, `page[limit]` and the `meta.page.after`
//! cursor followed until a page carries none. Every API or network failure becomes a source access error naming
//! the HTTP status (or "unreachable") and the host — never a key.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use crate::adapters::datadog::span_lister::{DatadogSpan, DatadogSpanLister, SpanQuery};
use crate::adapters::env_file::read_env_file;
use crate::domain::source_errors::ReadError;
use crate::js::string::js_trim;
use crate::js::{Object, Value, json, path};

const DEFAULT_SITE: &str = "datadoghq.com";
const SPANS_PATH: &str = "/api/v2/llm-obs/v1/spans/events";
/// Spans per page: inputs and outputs are large, a page is capped at 50 MB.
const PAGE_LIMIT: &str = "500";
const MISSING_CREDENTIALS: &str = "Datadog credentials missing — set DD_API_KEY and DD_APP_KEY (DD_SITE defaults to datadoghq.com) in the env, ~/.config/datadog/capture.env, or --datadog-env";

/// Resolved credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatadogCredentials {
    /// `https://api.<DD_SITE>`, or `DD_SITE` itself when it is a URL.
    pub host: String,
    pub api_key: String,
    pub app_key: String,
}

/// Where credentials come from, in order.
#[derive(Clone, Debug, Default)]
pub struct DatadogCredentialOptions {
    /// Environment read first (default: the process environment).
    pub env: Option<HashMap<String, String>>,
    /// `--datadog-env <file>`: read after the environment.
    pub env_file: Option<String>,
    /// Home holding `.config/datadog/capture.env`, read last (default `$HOME`).
    pub home_dir: Option<String>,
}

/// Resolve `DD_API_KEY`, `DD_APP_KEY` and `DD_SITE` (a site, or the URL of an API host)
/// from the environment, else the `--datadog-env` file, else
/// `~/.config/datadog/capture.env`. A missing key is a configuration error
/// naming the variables, never a value.
pub fn resolve_datadog_credentials(options: &DatadogCredentialOptions) -> Result<DatadogCredentials, ReadError> {
    let env = options.env.clone().unwrap_or_else(|| std::env::vars().collect());
    let home = options.home_dir.clone().unwrap_or_else(path::home_dir);
    let layers = [
        env,
        options.env_file.as_deref().map(read_env_file).unwrap_or_default(),
        read_env_file(&path::join(&[&home, ".config", "datadog", "capture.env"])),
    ];
    let value = |name: &str| {
        layers.iter().find_map(|layer| {
            layer
                .get(name)
                .map(|v| js_trim(v).to_string())
                .filter(|v| !v.is_empty())
        })
    };
    let (Some(api_key), Some(app_key)) = (value("DD_API_KEY"), value("DD_APP_KEY")) else {
        return Err(ReadError::SourceConfiguration(MISSING_CREDENTIALS.to_string()));
    };
    let site = value("DD_SITE").unwrap_or_else(|| DEFAULT_SITE.to_string());
    let host = if site.contains("://") {
        site.trim_end_matches('/').to_string()
    } else {
        format!("https://api.{site}")
    };
    Ok(DatadogCredentials { host, api_key, app_key })
}

/// Reads spans through the export API; credentials resolve on the first
/// call, so building the client needs none. Every request of a run shares one
/// HTTP agent.
pub struct DatadogSpanClient {
    credential_options: DatadogCredentialOptions,
    connection: OnceLock<Result<Connection, ReadError>>,
}

struct Connection {
    agent: ureq::Agent,
    credentials: DatadogCredentials,
}

impl DatadogSpanClient {
    pub fn new(env_file: Option<String>) -> Self {
        Self::with_options(DatadogCredentialOptions {
            env_file,
            ..DatadogCredentialOptions::default()
        })
    }

    pub fn with_options(credential_options: DatadogCredentialOptions) -> Self {
        Self {
            credential_options,
            connection: OnceLock::new(),
        }
    }

    fn connection(&self) -> Result<&Connection, ReadError> {
        self.connection
            .get_or_init(|| {
                let credentials = resolve_datadog_credentials(&self.credential_options)?;
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .http_status_as_error(false)
                    .timeout_global(Some(Duration::from_secs(60)))
                    .proxy(None)
                    .build()
                    .into();
                Ok(Connection { agent, credentials })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl DatadogSpanLister for DatadogSpanClient {
    fn list_spans(&self, query: &SpanQuery) -> Result<Vec<DatadogSpan>, ReadError> {
        let connection = self.connection()?;
        let mut spans = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = fetch_page(connection, query, cursor.as_deref())?;
            if let Some(Value::Array(data)) = page.get("data") {
                spans.extend(
                    data.iter()
                        .filter_map(Value::as_object)
                        .filter_map(|resource| resource.get("attributes").and_then(Value::as_object).cloned()),
                );
            }
            let after = page
                .get("meta")
                .and_then(Value::as_object)
                .and_then(|meta| meta.get("page"))
                .and_then(Value::as_object)
                .and_then(|p| p.get_str("after"))
                .filter(|after| !after.is_empty());
            match after {
                Some(next) => cursor = Some(next.to_string()),
                None => return Ok(spans),
            }
        }
    }
}

fn unreachable(host: &str, detail: &str) -> ReadError {
    ReadError::SourceAccess(format!("Datadog API unreachable at {host} ({detail})"))
}

fn fetch_page(connection: &Connection, query: &SpanQuery, cursor: Option<&str>) -> Result<Object, ReadError> {
    let Connection { agent, credentials } = connection;
    let host = credentials.host.as_str();
    let mut request = agent
        .get(format!("{host}{SPANS_PATH}"))
        .header("DD-API-KEY", &credentials.api_key)
        .header("DD-APPLICATION-KEY", &credentials.app_key)
        .query("page[limit]", PAGE_LIMIT);
    for (name, value) in [
        ("filter[from]", query.from.as_deref()),
        ("filter[tag][session_id]", query.session_id.as_deref()),
        ("filter[trace_id]", query.trace_id.as_deref()),
        ("page[cursor]", cursor),
    ] {
        if let Some(value) = value {
            request = request.query(name, value);
        }
    }
    let mut response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::Timeout(_)) => return Err(unreachable(host, "timeout")),
        Err(_) => return Err(unreachable(host, "fetch failed")),
    };
    let status = response.status().as_u16();
    if !(200..400).contains(&status) {
        return Err(ReadError::SourceAccess(format!("Datadog API {status} at {host}")));
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(u64::MAX)
        .read_to_string()
        .map_err(|_| unreachable(host, "fetch failed"))?;
    match json::parse(&body) {
        Ok(Value::Object(page)) => Ok(page),
        _ => Err(ReadError::SourceAccess(format!("Datadog API {status} at {host}"))),
    }
}
