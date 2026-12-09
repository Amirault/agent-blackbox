//! Command line: argument parsing (the contract of Node's `util.parseArgs`,
//! strict mode, whose error messages are part of the CLI output), source
//! dispatch and the session export.

pub mod report;

use crate::adapters::claude_code::transcript_reader::ClaudeCodeTranscriptReader;
use crate::adapters::datadog::conversation_reader::DatadogConversationReader;
use crate::adapters::datadog::span_client::DatadogSpanClient;
use crate::adapters::hermes::conversation_reader::HermesConversationReader;
use crate::adapters::jsonl::session_store::JsonlSessionStore;
use crate::adapters::langfuse::conversation_reader::LangfuseConversationReader;
use crate::adapters::langfuse::observation_client::LangfuseObservationClient;
use crate::adapters::oz::conversation_reader::OzConversationReader;
use crate::adapters::oz::run_store::OzRuns;
use crate::adapters::warp::conversation_reader::WarpConversationReader;
use crate::adapters::warp::proto_fetch::{
    HttpFetcher, LOCAL_PROTOS_ENV, PINNED, ProtoOrigin, default_cache_dir, load_table,
};
use crate::adapters::warp::proto_schema;
use crate::adapters::warp::sqlite_snapshot::WarpSqliteAdapter;
use crate::cli::report::{RunReport, format_session_report};
use crate::domain::models::Source;
use crate::domain::ports::SessionReader;
use crate::domain::session_grep::EVENT_KINDS;
use crate::domain::stamps::{parse_since_utc, parse_until_utc};
use crate::js::date;
use crate::usecases::extract_sessions::{ExtractSessionsOptions, extract_sessions};

/// Parsed command line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CliArgs {
    pub no_merge: bool,
    pub out: Option<String>,
    pub db_path: Option<String>,
    pub hermes_db_path: Option<String>,
    pub source: Option<String>,
    pub claude_root: Option<String>,
    pub langfuse_env: Option<String>,
    pub datadog_env: Option<String>,
    pub oz_runs: Option<String>,
    pub oz_dir: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub grep: Option<String>,
    pub kind: Option<String>,
    pub conversation: Option<String>,
    pub help: bool,
}

/// The outcome of a CLI run: lines to print and the exit code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub exit_code: i32,
}

impl Outcome {
    fn from_report(report: RunReport) -> Self {
        Self {
            stdout: report.stdout,
            stderr: report.stderr,
            exit_code: report.exit_code,
        }
    }

    fn usage_error(lines: Vec<String>) -> Self {
        let mut stderr = lines;
        stderr.push(USAGE.to_string());
        Self {
            stdout: vec![],
            stderr,
            exit_code: 2,
        }
    }

    fn error(lines: Vec<String>, exit_code: i32) -> Self {
        Self {
            stdout: vec![],
            stderr: lines,
            exit_code,
        }
    }
}

const USAGE: &str = "usage: agent-blackbox --source warp|claude-code|hermes|langfuse|datadog|oz [--since <ISO-8601>] [--until <ISO-8601>] [--grep <text> [--kind <kinds>]] [--conversation <cid>] [--no-merge] [--out dir] [--db-path path] [--claude-root dir] [--hermes-db-path path] [--langfuse-env file] [--datadog-env file] [--oz-runs id,…] [--oz-dir dir]";

const SOURCE_REQUIRED: &str = "error: --source is required for extraction (\"warp\", \"claude-code\", \"hermes\", \"langfuse\", \"datadog\", or \"oz\")";

const STRING_OPTIONS: [&str; 14] = [
    "out",
    "db-path",
    "hermes-db-path",
    "source",
    "claude-root",
    "langfuse-env",
    "datadog-env",
    "oz-runs",
    "oz-dir",
    "since",
    "until",
    "grep",
    "kind",
    "conversation",
];
const BOOLEAN_OPTIONS: [&str; 2] = ["no-merge", "help"];

fn option_display(name: &str) -> String {
    if name == "help" {
        "-h, --help".to_string()
    } else {
        format!("--{name}")
    }
}

fn set_string(args: &mut CliArgs, name: &str, value: String) {
    let slot = match name {
        "out" => &mut args.out,
        "db-path" => &mut args.db_path,
        "hermes-db-path" => &mut args.hermes_db_path,
        "source" => &mut args.source,
        "claude-root" => &mut args.claude_root,
        "langfuse-env" => &mut args.langfuse_env,
        "datadog-env" => &mut args.datadog_env,
        "oz-runs" => &mut args.oz_runs,
        "oz-dir" => &mut args.oz_dir,
        "since" => &mut args.since,
        "until" => &mut args.until,
        "grep" => &mut args.grep,
        "kind" => &mut args.kind,
        _ => &mut args.conversation,
    };
    *slot = Some(value);
}

fn set_boolean(args: &mut CliArgs, name: &str) {
    match name {
        "no-merge" => args.no_merge = true,
        _ => args.help = true,
    }
}

/// What replaces an option removed in 0.3, for a clearer usage error.
fn removed_option_hint(name: &str) -> Option<&'static str> {
    match name {
        "sessions" => Some("exporting sessions is the only mode, drop the flag"),
        "id" => Some("capture ids and CAPTURE_MARKER are gone; filter with --grep, --since/--until or --conversation"),
        _ => None,
    }
}

/// `parseArgs({ strict: true })` with this tool's options; the error is
/// Node's message.
pub fn parse_args(argv: &[String]) -> Result<CliArgs, String> {
    let mut args = CliArgs::default();
    let mut i = 0;
    while let Some(arg) = argv.get(i) {
        if arg == "--" {
            if let Some(next) = argv.get(i + 1) {
                return Err(format!(
                    "Unexpected argument '{next}'. This command does not take positional arguments"
                ));
            }
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline_value) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            if BOOLEAN_OPTIONS.contains(&name) {
                if inline_value.is_some() {
                    return Err(format!("Option '{}' does not take an argument", option_display(name)));
                }
                set_boolean(&mut args, name);
            } else if STRING_OPTIONS.contains(&name) {
                let value = if let Some(v) = inline_value {
                    v
                } else {
                    let Some(next) = argv.get(i + 1) else {
                        return Err(format!("Option '--{name} <value>' argument missing"));
                    };
                    if next.len() > 1 && next.starts_with('-') {
                        return Err(format!(
                            "Option '--{name}' argument is ambiguous.\nDid you forget to specify the option argument for '--{name}'?\nTo specify an option argument starting with a dash use '--{name}=-XYZ'."
                        ));
                    }
                    i += 1;
                    next.clone()
                };
                set_string(&mut args, name, value);
            } else if let Some(replacement) = removed_option_hint(name) {
                return Err(format!("--{name} was removed in 0.3: {replacement}"));
            } else {
                return Err(format!("Unknown option '--{name}'"));
            }
        } else if let Some(short) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            for c in short.chars() {
                if c == 'h' {
                    args.help = true;
                } else {
                    return Err(format!("Unknown option '-{c}'"));
                }
            }
        } else {
            return Err(format!(
                "Unexpected argument '{arg}'. This command does not take positional arguments"
            ));
        }
        i += 1;
    }
    Ok(args)
}

fn reader_for(args: &CliArgs, source: Source) -> Box<dyn SessionReader> {
    match source {
        Source::ClaudeCode => Box::new(ClaudeCodeTranscriptReader::new(args.claude_root.clone())),
        Source::Hermes => Box::new(HermesConversationReader::new(args.hermes_db_path.clone())),
        Source::Langfuse => Box::new(LangfuseConversationReader::new(
            LangfuseObservationClient::new(args.langfuse_env.clone()).with_time_slices(),
        )),
        Source::Datadog => Box::new(DatadogConversationReader::new(DatadogSpanClient::new(
            args.datadog_env.clone(),
        ))),
        Source::Oz => Box::new(OzConversationReader::new(OzRuns::new(
            args.oz_runs
                .iter()
                .flat_map(|ids| ids.split(','))
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect(),
            args.oz_dir.clone(),
        ))),
        Source::Warp => Box::new(WarpConversationReader::new(WarpSqliteAdapter::new(
            args.db_path.clone(),
        ))),
    }
}

fn parse_source(value: &str) -> Result<Source, Outcome> {
    Source::parse(value).ok_or_else(|| {
        Outcome::usage_error(vec![format!(
            "error: --source must be \"warp\", \"claude-code\", \"hermes\", \"langfuse\", \"datadog\", or \"oz\" (got \"{value}\")"
        )])
    })
}

/// Run the CLI on `argv` (without the program name).
pub fn run(argv: &[String]) -> Outcome {
    let args = match parse_args(argv) {
        Ok(args) => args,
        Err(message) => return Outcome::usage_error(vec![format!("error: {message}")]),
    };
    if args.help {
        return Outcome {
            stdout: vec![USAGE.to_string()],
            stderr: vec![],
            exit_code: 0,
        };
    }
    let source = match args.source.as_deref().map(parse_source).transpose() {
        Ok(source) => source,
        Err(outcome) => return outcome,
    };

    let Some(source) = source else {
        return Outcome::usage_error(vec![SOURCE_REQUIRED.to_string()]);
    };
    if let Some(since) = &args.since
        && parse_since_utc(since).is_none()
    {
        return Outcome::usage_error(vec![format!(
            "error: --since \"{since}\" is not a parseable ISO-8601 date or datetime"
        )]);
    }
    if let Some(until) = &args.until
        && parse_until_utc(until).is_none()
    {
        return Outcome::usage_error(vec![format!(
            "error: --until \"{until}\" is not a parseable ISO-8601 date or datetime"
        )]);
    }
    if args.grep.as_deref() == Some("") {
        return Outcome::usage_error(vec!["error: --grep needs a non-empty text".to_string()]);
    }
    let grep_kinds = match grep_kinds(&args) {
        Ok(kinds) => kinds,
        Err(outcome) => return outcome,
    };
    export_sessions(&args, source, grep_kinds)
}

/// The `--kind` list: known kinds only, and only together with `--grep`.
fn grep_kinds(args: &CliArgs) -> Result<Vec<String>, Outcome> {
    let Some(raw) = &args.kind else {
        return Ok(Vec::new());
    };
    if args.grep.is_none() {
        return Err(Outcome::usage_error(vec![
            "error: --kind only narrows --grep: give --grep <text> too".to_string(),
        ]));
    }
    let kinds: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(unknown) = kinds.iter().find(|kind| !EVENT_KINDS.contains(&kind.as_str())) {
        return Err(Outcome::usage_error(vec![format!(
            "error: --kind \"{unknown}\" is not one of {}",
            EVENT_KINDS.join(", ")
        )]));
    }
    Ok(kinds)
}

/// The export: exit 2 for a source configuration error (missing
/// Langfuse or Datadog credentials), 1 for a read failure or zero sessions, 0 otherwise.
fn export_sessions(args: &CliArgs, source: Source, grep_kinds: Vec<String>) -> Outcome {
    let Some(extracted_at) = date::to_iso_string(date::now_ms()) else {
        return Outcome::error(vec!["error: the system clock is out of range".to_string()], 1);
    };
    let schema_warning = match source {
        Source::Warp => install_warp_schema().err(),
        _ => None,
    };
    let reader = reader_for(args, source);
    let store = JsonlSessionStore::new(args.out.as_deref().unwrap_or("out"));
    let summary = extract_sessions(
        reader.as_ref(),
        &store,
        ExtractSessionsOptions {
            source,
            since: args.since.clone(),
            until: args.until.clone(),
            grep: args.grep.clone(),
            grep_kinds,
            conversation: args.conversation.clone(),
            no_merge: args.no_merge,
            extracted_at,
        },
    );
    let mut outcome = match summary {
        Ok(summary) => Outcome::from_report(format_session_report(&summary)),
        Err(error) => Outcome::error(vec![format!("error: {}", error.message())], error.exit_code()),
    };
    if let Some(reason) = schema_warning {
        outcome.stderr.insert(
            0,
            format!("warning: Warp field names unavailable ({reason}) — protobuf field paths stay numbered"),
        );
    }
    outcome
}

/// Install the Warp field table for this run: from the local copy named by
/// `AGENT_BLACKBOX_WARP_PROTOS`, else the pinned protos (cached, or fetched).
fn install_warp_schema() -> Result<(), String> {
    let local = std::env::var_os(LOCAL_PROTOS_ENV).filter(|dir| !dir.is_empty());
    let table = if let Some(dir) = &local {
        load_table(&ProtoOrigin::Local(std::path::Path::new(dir)))?
    } else {
        let cache_dir = default_cache_dir().ok_or("no home directory for the cache")?;
        load_table(&ProtoOrigin::Pinned {
            cache_dir: &cache_dir,
            fetcher: &HttpFetcher,
            pins: &PINNED,
        })?
    };
    proto_schema::install(&table);
    Ok(())
}
