//! `Number.prototype.toString()` (radix 10), as `JSON.stringify` and template
//! literals print numbers.

/// Format `value` exactly as JavaScript prints a number.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value < 0.0 {
        return format!("-{}", number_to_string(-value));
    }
    // Rust's `{:e}` always prints d.ddddde<exp>; fall back to it verbatim otherwise.
    let Some((digits, n)) = shortest_digits(value) else {
        return format!("{value:e}");
    };
    let k = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    let count = |n: i32| usize::try_from(n).unwrap_or(0);

    if k <= n && n <= 21 {
        let mut out = digits;
        out.extend(std::iter::repeat_n('0', count(n - k)));
        out
    } else if 0 < n && n <= 21 {
        let (integer, fraction) = digits.split_at_checked(count(n)).unwrap_or((&digits, ""));
        format!("{integer}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{}", "0".repeat(count(-n)), digits)
    } else {
        let e = n - 1;
        let sign = if e < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{digits}e{sign}{}", e.abs())
        } else {
            let (first, rest) = digits.split_at_checked(1).unwrap_or((&digits, ""));
            format!("{first}.{rest}e{sign}{}", e.abs())
        }
    }
}

/// Shortest round-trip digits `d1d2..dk` and exponent `n` such that
/// `value = 0.d1d2..dk * 10^n`, read from Rust's `{:e}` (d.ddddde<exp>).
fn shortest_digits(value: f64) -> Option<(String, i32)> {
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e')?;
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let n = exponent.parse::<i32>().ok()? + 1;
    Some((digits, n))
}

#[cfg(test)]
mod tests {
    use super::number_to_string;

    #[test]
    fn prints_like_javascript() {
        let cases = [
            (1.0, "1"),
            (1.5, "1.5"),
            (-0.0, "0"),
            (100.0, "100"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (1.2345e-7, "1.2345e-7"),
            (0.000_001, "0.000001"),
            (1e-7, "1e-7"),
            (123_456_789_012_345_680_000_000.0, "1.2345678901234569e+23"),
            (12_345_678_901_234_567_890.0, "12345678901234567000"),
            (0.1, "0.1"),
            (1_784_000_000.123_456, "1784000000.123456"),
            (-2.5e-10, "-2.5e-10"),
        ];
        for (value, expected) in cases {
            assert_eq!(number_to_string(value), expected, "{value}");
        }
    }
}
