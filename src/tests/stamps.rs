//! `--since` / `--until` value parsing.

use crate::domain::stamps::{parse_since_utc, parse_until_utc};
use crate::js::date;

fn epoch(iso: &str) -> f64 {
    date::parse(iso)
}

#[test]
fn impossible_calendar_dates_are_rejected() {
    // Given
    let values = [
        "2026-11-31",
        "2026-02-30",
        "2026-13-01",
        "2026-00-10",
        "2026-11-31T10:00:00Z",
    ];

    // When
    let parsed: Vec<Option<f64>> = values.iter().map(|v| parse_since_utc(v)).collect();

    // Then
    assert_eq!(parsed, vec![None; values.len()]);
}

#[test]
fn a_space_separated_datetime_reads_like_its_t_form() {
    // Given — the format Warp stamps are written in
    let spaced = "2026-09-25 18:30:02";

    // When
    let parsed = parse_since_utc(spaced);

    // Then
    assert_eq!(parsed, Some(epoch("2026-09-25T18:30:02.000Z")));
}

#[test]
fn a_bare_until_date_ends_at_the_next_midnight() {
    // Given
    let until = "2026-02-28";

    // When
    let end = parse_until_utc(until);

    // Then
    assert_eq!(end, Some(epoch("2026-03-01T00:00:00.000Z")));
}
