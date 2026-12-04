//! Pure CLI diagnostics: success/anomaly lines and exit code.

use crate::domain::models::{SessionRunSummary, SkippedRow};

/// What the CLI should print and exit with for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunReport {
    pub exit_code: i32,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
}

fn skipped_line(r: &SkippedRow) -> String {
    format!("skipped row: table={} reason=\"{}\" ({})", r.table, r.reason, r.detail)
}

/// Format the report for one export run: one `wrote <path> (N events)`
/// line per written file, then the `N sessions: W written, S unchanged, U
/// untouched` tally; exit 1 when zero sessions were enumerated.
pub fn format_session_report(summary: &SessionRunSummary) -> RunReport {
    let mut warnings = summary.warnings.clone();
    warnings.extend(summary.skipped_rows.iter().map(skipped_line));

    if summary.enumerated == 0 {
        let mut reasons = Vec::new();
        if let Some(since) = &summary.since {
            reasons.push(format!("--since {since} too recent"));
        }
        if let Some(until) = &summary.until {
            reasons.push(format!("--until {until} too early"));
        }
        if let Some(conversation) = &summary.conversation {
            reasons.push(format!(
                "--conversation {conversation} not found in the store or the time window"
            ));
        }
        let reason_text = if reasons.is_empty() {
            String::new()
        } else {
            format!(" ({})", reasons.join(", "))
        };
        let mut stderr = vec![format!("no sessions enumerated{reason_text} — nothing written.")];
        stderr.extend(warnings);
        return RunReport {
            exit_code: 1,
            stdout: vec![],
            stderr,
        };
    }

    if let Some(grep) = &summary.grep
        && summary.written.is_empty()
        && summary.unchanged.is_empty()
    {
        let mut stderr = vec![format!(
            "no session matches --grep \"{grep}\" ({} enumerated) — nothing written.",
            summary.enumerated
        )];
        stderr.extend(warnings);
        return RunReport {
            exit_code: 1,
            stdout: vec![],
            stderr,
        };
    }

    let mut stdout: Vec<String> = summary
        .written
        .iter()
        .map(|w| format!("wrote {} ({} events)", w.path, w.events))
        .collect();
    let grep_tally = summary
        .grep
        .as_ref()
        .map(|grep| format!(", {} not matching --grep \"{grep}\"", summary.unmatched.len()))
        .unwrap_or_default();
    let tally = format!(
        "{} {}: {} written, {} unchanged, {} untouched{grep_tally}",
        summary.enumerated,
        if summary.enumerated == 1 { "session" } else { "sessions" },
        summary.written.len(),
        summary.unchanged.len(),
        summary.untouched.len()
    );
    stdout.push(tally);
    let stderr = if warnings.is_empty() {
        vec![]
    } else {
        std::iter::once("warnings:".to_string()).chain(warnings).collect()
    };
    RunReport {
        exit_code: 0,
        stdout,
        stderr,
    }
}
