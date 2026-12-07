//! The Langfuse v2 observations endpoint, read-only, over HTTP.
//!
//! Mirrors the request the official JavaScript SDK sends
//! (`api.observations.getMany`): `GET <host>/api/public/v2/observations` with
//! Basic auth, `fields`, `limit=1000` and a cursor followed until a page
//! carries none; 408/429/5xx retried twice with backoff. Every API or network
//! failure becomes a source access error naming the HTTP status (or
//! "unreachable") and the host — never a key.

use std::collections::HashMap;
use std::fs;
use std::sync::OnceLock;
use std::time::Duration;

use crate::adapters::langfuse::observation_lister::{LangfuseObservation, LangfuseObservationLister, ObservationQuery};
use crate::adapters::parallel::parallel_map_with;
use crate::domain::source_errors::ReadError;
use crate::js::string::js_trim;
use crate::js::{Value, date, json, path};

const DEFAULT_HOST: &str = "https://cloud.langfuse.com";
const CONTENT_FIELDS: &str = "core,basic,io,metadata,trace_context,model,usage";
const ACTIVITY_FIELDS: &str = "core,basic,time";
const PAGE_LIMIT: &str = "1000";
const MAX_RETRIES: u32 = 2;
/// A windowed listing is read as consecutive time slices, several at once:
/// the endpoint pages with a cursor, one page after the other. A slice lasts
/// at least an hour, and a window holds at most `MAX_SLICES` of them.
const SLICE_MS: f64 = 3_600_000.0;
const MAX_SLICES: f64 = 256.0;
/// Slices read at once.
const SLICES_IN_FLIGHT: usize = 8;
/// Kept-alive connections to the host: at least the reader's requests in flight.
const MAX_IDLE_CONNECTIONS: usize = 16;
const MISSING_CREDENTIALS: &str = "Langfuse credentials missing — set LANGFUSE_PUBLIC_KEY and LANGFUSE_SECRET_KEY (LANGFUSE_HOST defaults to https://cloud.langfuse.com) in the env, ~/.config/langfuse/capture.env, or --langfuse-env";

/// Resolved credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LangfuseCredentials {
    pub host: String,
    pub public_key: String,
    pub secret_key: String,
}

/// Where credentials come from, in order.
#[derive(Clone, Debug, Default)]
pub struct LangfuseCredentialOptions {
    /// Environment read first (default: the process environment).
    pub env: Option<HashMap<String, String>>,
    /// `--langfuse-env <file>`: read after the environment.
    pub env_file: Option<String>,
    /// Home holding `.config/langfuse/capture.env`, read last (default `$HOME`).
    pub home_dir: Option<String>,
}

/// Resolve each `LANGFUSE_*` variable from the environment, else the
/// `--langfuse-env` file, else `~/.config/langfuse/capture.env`. The host
/// defaults to Langfuse Cloud; a missing key is a configuration error naming
/// the variables, never a value.
pub fn resolve_langfuse_credentials(options: &LangfuseCredentialOptions) -> Result<LangfuseCredentials, ReadError> {
    let env = options.env.clone().unwrap_or_else(|| std::env::vars().collect());
    let home = options.home_dir.clone().unwrap_or_else(path::home_dir);
    let layers = [
        env,
        options.env_file.as_deref().map(read_env_file).unwrap_or_default(),
        read_env_file(&path::join(&[&home, ".config", "langfuse", "capture.env"])),
    ];
    let value = |name: &str| {
        layers.iter().find_map(|layer| {
            layer
                .get(name)
                .map(|v| js_trim(v).to_string())
                .filter(|v| !v.is_empty())
        })
    };
    let (Some(public_key), Some(secret_key)) = (value("LANGFUSE_PUBLIC_KEY"), value("LANGFUSE_SECRET_KEY")) else {
        return Err(ReadError::SourceConfiguration(MISSING_CREDENTIALS.to_string()));
    };
    Ok(LangfuseCredentials {
        host: value("LANGFUSE_HOST").unwrap_or_else(|| DEFAULT_HOST.to_string()),
        public_key,
        secret_key,
    })
}

/// Dotenv-style `KEY=value` lines (optional `export `, quotes, `#` comments);
/// a missing file is empty.
fn read_env_file(file: &str) -> HashMap<String, String> {
    let mut entries = HashMap::new();
    let Ok(bytes) = fs::read(file) else { return entries };
    for raw_line in String::from_utf8_lossy(&bytes).split('\n') {
        let mut line = js_trim(raw_line);
        if let Some(rest) = line.strip_prefix("export")
            && rest.starts_with(|c: char| c.is_whitespace())
        {
            line = rest.trim_start();
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        if line.starts_with('#') || raw_key.is_empty() {
            continue;
        }
        let key = js_trim(raw_key).to_string();
        let mut value = js_trim(raw_value);
        for quote in ['\'', '"'] {
            if let Some(inner) = value.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote))
                && !inner.contains('\n')
            {
                value = inner;
                break;
            }
        }
        entries.insert(key, value.to_string());
    }
    entries
}

/// `base64` of `user:password` for Basic auth.
fn basic_auth(user: &str, password: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!("{user}:{password}").into_bytes();
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        for i in 0..4 {
            let sextet = (n >> (18 - 6 * i)) & 63;
            let symbol = usize::try_from(sextet).ok().and_then(|s| ALPHABET.get(s));
            match symbol {
                Some(&symbol) if i <= chunk.len() => out.push(char::from(symbol)),
                _ => out.push('='),
            }
        }
    }
    format!("Basic {out}")
}

/// Reads observations through the v2 endpoint; credentials resolve on the
/// first call, so building the client needs none. Every request of a run
/// shares one HTTP agent, so connections are reused instead of opening a new
/// TLS session per listing.
pub struct LangfuseObservationClient {
    credential_options: LangfuseCredentialOptions,
    connection: OnceLock<Result<Connection, ReadError>>,
    time_slices: bool,
}

/// What every request needs, resolved once.
struct Connection {
    agent: ureq::Agent,
    url: String,
    auth: String,
    host: String,
}

impl LangfuseObservationClient {
    pub fn new(env_file: Option<String>) -> Self {
        Self {
            credential_options: LangfuseCredentialOptions {
                env_file,
                ..LangfuseCredentialOptions::default()
            },
            connection: OnceLock::new(),
            time_slices: false,
        }
    }

    pub fn with_options(credential_options: LangfuseCredentialOptions) -> Self {
        Self {
            credential_options,
            connection: OnceLock::new(),
            time_slices: false,
        }
    }

    /// Read a listing bounded only by its start as time slices in parallel
    /// (`time_slices`); without it, every listing is one cursor walk.
    #[must_use]
    pub fn with_time_slices(self) -> Self {
        Self {
            time_slices: true,
            ..self
        }
    }

    fn connection(&self) -> Result<&Connection, ReadError> {
        self.connection
            .get_or_init(|| {
                let credentials = resolve_langfuse_credentials(&self.credential_options)?;
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .http_status_as_error(false)
                    .timeout_global(Some(Duration::from_secs(60)))
                    .proxy(None)
                    .max_idle_connections_per_host(MAX_IDLE_CONNECTIONS)
                    .build()
                    .into();
                Ok(Connection {
                    agent,
                    url: format!("{}/api/public/v2/observations", credentials.host.trim_end_matches('/')),
                    auth: basic_auth(&credentials.public_key, &credentials.secret_key),
                    host: credentials.host,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Every page of the query; a listing bounded only by `from_start_time`
    /// is split into time slices read in parallel, then merged in slice order
    /// without duplicates (an observation on a slice boundary, the same trace and
    /// id, is kept once).
    fn all_pages(&self, fields: &str, query: &ObservationQuery) -> Result<Vec<LangfuseObservation>, ReadError> {
        let Some(slices) = time_slices(query).filter(|_| self.time_slices) else {
            return self.pages(fields, query);
        };
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut observations = Vec::new();
        for slice in parallel_map_with(SLICES_IN_FLIGHT, &slices, |slice| self.pages(fields, slice)) {
            for observation in slice? {
                // Ids repeat across traces (span ids of some SDKs): a duplicate is the same trace and id.
                let key = format!(
                    "{}\u{0}{}",
                    crate::domain::models::js_display(observation.get("traceId")),
                    crate::domain::models::js_display(observation.get("id"))
                );
                if seen.insert(key) {
                    observations.push(observation);
                }
            }
        }
        Ok(observations)
    }

    fn pages(&self, fields: &str, query: &ObservationQuery) -> Result<Vec<LangfuseObservation>, ReadError> {
        let Connection { agent, url, auth, host } = self.connection()?;
        let mut observations = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = fetch_page(agent, url, auth, fields, query, cursor.as_deref(), host)?;
            let meta = page.get("meta").and_then(Value::as_object);
            if let Some(Value::Array(data)) = page.get("data") {
                observations.extend(data.iter().filter_map(|o| o.as_object().cloned()));
            }
            match meta.and_then(|m| m.get("cursor")) {
                Some(Value::String(next)) if !next.is_empty() => cursor = Some(next.clone()),
                _ => return Ok(observations),
            }
        }
    }
}

/// The time slices of a listing bounded only by its start (the last one left
/// open, so nothing started after the run began is missed); none for any
/// other listing or a window shorter than one slice.
fn time_slices(query: &ObservationQuery) -> Option<Vec<ObservationQuery>> {
    if query.session_id.is_some() || query.trace_id.is_some() || query.to_start_time.is_some() {
        return None;
    }
    let from = date::parse(query.from_start_time.as_deref()?);
    let now = date::now_ms();
    if !from.is_finite() || now - from <= SLICE_MS {
        return None;
    }
    let length = SLICE_MS.max((now - from) / MAX_SLICES);
    let mut slices = Vec::new();
    let mut start = from;
    while start < now {
        let end = start + length;
        slices.push(ObservationQuery {
            from_start_time: Some(date::to_iso_string(start)?),
            to_start_time: if end < now {
                Some(date::to_iso_string(end)?)
            } else {
                None
            },
            ..ObservationQuery::default()
        });
        start = end;
    }
    Some(slices)
}

fn unreachable(host: &str, detail: &str) -> ReadError {
    ReadError::SourceAccess(format!("Langfuse API unreachable at {host} ({detail})"))
}

fn fetch_page(
    agent: &ureq::Agent,
    url: &str,
    auth: &str,
    fields: &str,
    query: &ObservationQuery,
    cursor: Option<&str>,
    host: &str,
) -> Result<crate::js::Object, ReadError> {
    let mut attempt = 0;
    loop {
        let mut request = agent
            .get(url)
            .header("Authorization", auth)
            .query("fields", fields)
            .query("limit", PAGE_LIMIT);
        if let Some(cursor) = cursor {
            request = request.query("cursor", cursor);
        }
        if let Some(session_id) = &query.session_id {
            request = request.query("sessionId", session_id);
        }
        if let Some(trace_id) = &query.trace_id {
            request = request.query("traceId", trace_id);
        }
        if let Some(from) = &query.from_start_time {
            request = request.query("fromStartTime", from);
        }
        if let Some(to) = &query.to_start_time {
            request = request.query("toStartTime", to);
        }
        let mut response = match request.call() {
            Ok(response) => response,
            Err(ureq::Error::Timeout(_)) => {
                return Err(unreachable(
                    host,
                    "Timeout exceeded when calling GET /api/public/v2/observations.",
                ));
            }
            Err(_) => return Err(unreachable(host, "fetch failed")),
        };
        let status = response.status().as_u16();
        if (status == 408 || status == 429 || status >= 500) && attempt < MAX_RETRIES {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|s| *s > 0);
            let delay = retry_after.map_or(1000 * 2u64.pow(attempt), |s| (s * 1000).min(60_000));
            std::thread::sleep(Duration::from_millis(delay));
            attempt += 1;
            continue;
        }
        if !(200..400).contains(&status) {
            return Err(ReadError::SourceAccess(format!("Langfuse API {status} at {host}")));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .read_to_string()
            .map_err(|_| unreachable(host, "fetch failed"))?;
        return match json::parse(&body) {
            Ok(Value::Object(page)) => Ok(page),
            _ => Err(ReadError::SourceAccess(format!("Langfuse API {status} at {host}"))),
        };
    }
}

impl LangfuseObservationLister for LangfuseObservationClient {
    fn list_observations(&self, query: &ObservationQuery) -> Result<Vec<LangfuseObservation>, ReadError> {
        self.all_pages(CONTENT_FIELDS, query)
    }

    fn list_activity(&self, query: &ObservationQuery) -> Result<Vec<LangfuseObservation>, ReadError> {
        self.all_pages(ACTIVITY_FIELDS, query)
    }
}

#[cfg(test)]
mod time_slices_tests {
    use super::{ObservationQuery, SLICE_MS, time_slices};
    use crate::js::date;

    fn window_from(ms_ago: f64) -> ObservationQuery {
        ObservationQuery {
            from_start_time: date::to_iso_string(date::now_ms() - ms_ago),
            ..ObservationQuery::default()
        }
    }

    #[test]
    fn given_a_window_of_three_and_a_half_hours_when_sliced_then_four_contiguous_hours_the_last_one_open() {
        // Given
        let query = window_from(3.5 * SLICE_MS);

        // When
        let slices = time_slices(&query).unwrap_or_default();

        // Then
        assert_eq!(slices.len(), 4);
        assert_eq!(
            slices.first().and_then(|s| s.from_start_time.clone()),
            query.from_start_time
        );
        for pair in slices.windows(2) {
            if let [before, after] = pair {
                assert_eq!(before.to_start_time, after.from_start_time);
            }
        }
        assert_eq!(slices.last().and_then(|s| s.to_start_time.clone()), None);
    }

    #[test]
    fn given_a_window_of_years_when_sliced_then_it_holds_at_most_the_slice_cap() {
        // Given
        let query = window_from(3.0 * 365.0 * 24.0 * SLICE_MS);

        // When
        let slices = time_slices(&query).unwrap_or_default();

        // Then
        assert!((256..=257).contains(&slices.len()), "{}", slices.len());
    }

    #[test]
    fn given_a_trace_query_or_a_short_window_when_sliced_then_it_is_read_whole() {
        // Given
        let trace = ObservationQuery {
            trace_id: Some("tr-1".to_string()),
            ..window_from(5.0 * SLICE_MS)
        };
        let short = window_from(SLICE_MS / 2.0);

        // When / Then
        assert_eq!(time_slices(&trace), None);
        assert_eq!(time_slices(&short), None);
        assert_eq!(time_slices(&ObservationQuery::default()), None);
    }
}
