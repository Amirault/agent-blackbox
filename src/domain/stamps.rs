//! Pure timestamp parsing shared by the session-mode adapters and the CLI.
//!
//! Two formats matter:
//! - source-native stamps (Warp/SQLite: UTC "YYYY-MM-DD HH:MM:SS(.ffffff)"),
//!   compared for skip-unchanged as RAW strings (no parsing) but parsed as UTC
//!   for the `--since` cutoff;
//! - `--since` values (ISO-8601 date or datetime), validated by the CLI (exit 2
//!   when unparseable) and parsed to the same UTC epoch scale.

use crate::js::date;
use crate::js::string::js_trim;

/// Parse a SQLite-style UTC stamp ("2026-06-30 12:00:00", fraction optional,
/// `T` or space) as epoch milliseconds; `None` when the shape does not match.
/// Fractional seconds beyond milliseconds are truncated.
pub fn parse_stamp_utc(stamp: &str) -> Option<f64> {
    let s = js_trim(stamp).as_bytes();
    let digit = |i: usize| s.get(i).is_some_and(u8::is_ascii_digit);
    let byte_is = |i: usize, expected: u8| s.get(i) == Some(&expected);
    let shape = s.len() >= 19
        && (0..4).all(digit)
        && byte_is(4, b'-')
        && digit(5)
        && digit(6)
        && byte_is(7, b'-')
        && digit(8)
        && digit(9)
        && (byte_is(10, b'T') || byte_is(10, b' '))
        && digit(11)
        && digit(12)
        && byte_is(13, b':')
        && digit(14)
        && digit(15)
        && byte_is(16, b':')
        && digit(17)
        && digit(18);
    if !shape {
        return None;
    }
    let fraction = match s.get(19..) {
        None | Some([]) => "",
        Some([b'.', rest @ ..]) if !rest.is_empty() && rest.iter().all(u8::is_ascii_digit) => {
            std::str::from_utf8(rest).ok()?
        }
        Some(_) => return None,
    };
    let mut millis: String = fraction.chars().take(3).collect();
    while millis.len() < 3 {
        millis.push('0');
    }
    let text = format!(
        "{}T{}.{}Z",
        std::str::from_utf8(s.get(..10)?).ok()?,
        std::str::from_utf8(s.get(11..19)?).ok()?,
        millis
    );
    let epoch = date::parse(&text);
    if epoch.is_nan() { None } else { Some(epoch) }
}

/// Whether `b[range]` exists and holds only ASCII digits.
fn all_digits(b: &[u8], range: std::ops::Range<usize>) -> bool {
    b.get(range).is_some_and(|part| part.iter().all(u8::is_ascii_digit))
}

fn is_date_only(b: &[u8]) -> bool {
    b.len() == 10
        && all_digits(b, 0..4)
        && b.get(4) == Some(&b'-')
        && all_digits(b, 5..7)
        && b.get(7) == Some(&b'-')
        && all_digits(b, 8..10)
}

fn has_zone_suffix(value: &str) -> bool {
    if value.ends_with('Z') {
        return true;
    }
    let b = value.as_bytes();
    let tail = |width: usize| b.len().checked_sub(width).and_then(|start| b.get(start..));
    let digits = |part: &[&u8]| part.iter().all(|c| c.is_ascii_digit());
    // [+-]\d{2}:?\d{2}$
    matches!(tail(6), Some([b'+' | b'-', h1, h2, b':', m1, m2]) if digits(&[h1, h2, m1, m2]))
        || matches!(tail(5), Some([b'+' | b'-', h1, h2, m1, m2]) if digits(&[h1, h2, m1, m2]))
}

/// Parse a `--since` value (ISO-8601 date or datetime) as UTC epoch
/// milliseconds; `None` when unparseable (a CLI usage error).
///
/// A bare date means midnight UTC; a day that does not exist (`2026-11-31`)
/// is rejected. A datetime may use `T` or a space; without a zone suffix it is
/// read as UTC; `Z` and `±HH:MM` suffixes are honored.
pub fn parse_since_utc(value: &str) -> Option<f64> {
    let value = value.replacen(' ', "T", 1);
    let date_part = value.get(..10)?;
    if !is_real_calendar_date(date_part) {
        return None;
    }
    if value.len() == 10 {
        return Some(date::parse(&format!("{value}T00:00:00.000Z")));
    }
    if value.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let with_zone = if has_zone_suffix(&value) {
        value.clone()
    } else {
        format!("{value}Z")
    };
    let epoch = date::parse(&with_zone);
    if epoch.is_nan() { None } else { Some(epoch) }
}

/// `YYYY-MM-DD` naming a day that exists (no 2026-11-31, no month 13).
fn is_real_calendar_date(text: &str) -> bool {
    if !is_date_only(text.as_bytes()) {
        return false;
    }
    let midnight = date::parse(&format!("{text}T00:00:00.000Z"));
    date::to_iso_string(midnight).is_some_and(|iso| iso.starts_with(text))
}

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// The exclusive end of an `--until` value, as UTC epoch milliseconds; `None`
/// when unparseable. A bare date includes that whole day (the end is the next
/// midnight UTC); a datetime includes that instant.
pub fn parse_until_utc(value: &str) -> Option<f64> {
    let instant = parse_since_utc(value)?;
    if is_date_only(value.as_bytes()) {
        return Some(instant + DAY_MS);
    }
    Some(instant + 1.0)
}
