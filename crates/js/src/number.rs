//! Conversions between numbers and text.

use crate::string::Str;

/// The shortest decimal digits that identify the number, and the position of
/// the decimal point relative to their start.
fn shortest(n: f64) -> (String, i32) {
    let mut space = zmij::Buffer::new();
    let s = space.format_finite(n);
    let (m, e) = s.split_once('e').unwrap_or((s, "0"));
    let (whole, part) = m.split_once('.').unwrap_or((m, ""));
    let mut digits = String::with_capacity(20);
    digits.push_str(whole);
    digits.push_str(part);
    let zeros = digits.len() - digits.trim_start_matches('0').len();
    let point = whole.len() as i32 + e.parse::<i32>().unwrap_or(0) - zeros as i32;
    digits.drain(..zeros);
    digits.truncate(digits.trim_end_matches('0').len());
    (digits, point)
}

/// `Number::toString` in radix 10.
pub fn to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return (n as i64).to_string();
    }
    let (digits, point) = shortest(n.abs());
    let k = digits.len() as i32;
    let sign = if n < 0.0 { "-" } else { "" };
    let body = if k <= point && point <= 21 {
        digits + &"0".repeat((point - k) as usize)
    } else if 0 < point && point <= 21 {
        format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat(-point as usize))
    } else {
        exponential(&digits, point - 1)
    };
    format!("{sign}{body}")
}

fn exponential(digits: &str, e: i32) -> String {
    let sign = if e < 0 { '-' } else { '+' };
    let dot = if digits.len() > 1 { "." } else { "" };
    format!("{}{dot}{}e{sign}{}", &digits[..1], &digits[1..], e.abs())
}

/// The exact decimal expansion: digits and the position of the point.
fn exact(n: f64) -> (Vec<u8>, i32) {
    let s = format!("{n:.1074}");
    let (whole, fraction) = s.split_once('.').unwrap_or((&s, ""));
    let all: Vec<u8> = whole.bytes().chain(fraction.bytes()).collect();
    let zeros = all.iter().take_while(|&&c| c == b'0').count();
    (all[zeros..].to_vec(), whole.len() as i32 - zeros as i32)
}

/// Rounds to `count` digits, halves up. Returns the digits and the point.
fn round_digits(n: f64, count: i32) -> (String, i32) {
    let (mut d, mut point) = exact(n);
    if count < 0 {
        return (String::new(), point);
    }
    let count = count as usize;
    d.resize(d.len().max(count + 1), b'0');
    let up = d[count] >= b'5';
    d.truncate(count);
    if up {
        let mut i = count;
        loop {
            if i == 0 {
                d.insert(0, b'1');
                point += 1;
                break;
            }
            i -= 1;
            if d[i] == b'9' {
                d[i] = b'0';
            } else {
                d[i] += 1;
                break;
            }
        }
    }
    (String::from_utf8(d).unwrap_or_default(), point)
}

/// `Number.prototype.toFixed` for a finite number below 1e21.
pub fn to_fixed(n: f64, places: usize) -> String {
    let sign = if n < 0.0 { "-" } else { "" };
    let (_, point) = if n == 0.0 { (vec![], 0) } else { exact(n.abs()) };
    // The digits count multiples of 10^-places.
    let mut s = if n == 0.0 { String::new() } else { round_digits(n.abs(), point + places as i32).0 };
    if s.is_empty() {
        s = "0".into();
    }
    if s.len() <= places {
        s = "0".repeat(places + 1 - s.len()) + &s;
    }
    let at = s.len() - places;
    let out = if places == 0 { s } else { format!("{}.{}", &s[..at], &s[at..]) };
    format!("{sign}{out}")
}

/// `toPrecision` with a precision from 1 to 100.
pub fn to_precision(n: f64, p: usize) -> String {
    let sign = if n < 0.0 { "-" } else { "" };
    let (mut digits, mut point) = if n == 0.0 { ("0".repeat(p), 1) } else { round_digits(n.abs(), p as i32) };
    digits.truncate(p);
    let e = point - 1;
    let body = if e < -6 || e >= p as i32 {
        exponential(&digits, e)
    } else if e == p as i32 - 1 {
        digits
    } else if e >= 0 {
        format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
    } else {
        point = -point;
        format!("0.{}{digits}", "0".repeat(point as usize))
    };
    format!("{sign}{body}")
}

/// `toExponential`; without a digit count, as many as needed.
pub fn to_exponential(n: f64, places: Option<usize>) -> String {
    let sign = if n < 0.0 { "-" } else { "" };
    let (digits, point) = match places {
        _ if n == 0.0 => ("0".repeat(places.unwrap_or(0) + 1), 1),
        None => shortest(n.abs()),
        Some(p) => {
            let (mut d, point) = round_digits(n.abs(), p as i32 + 1);
            d.truncate(p + 1);
            (d, point)
        }
    };
    format!("{sign}{}", exponential(&digits, point - 1))
}

/// `Number.prototype.toString` in another radix.
pub fn to_radix(n: f64, radix: u32) -> String {
    if !n.is_finite() || radix == 10 {
        return to_string(n);
    }
    let digit = |d: u32| std::char::from_digit(d, radix).unwrap_or('0');
    let (whole, mut fraction) = (n.abs().trunc(), n.abs().fract());
    let mut out = match crate::bigint::BigInt::from_f64(whole) {
        Some(b) => b.to_string_radix(radix),
        None => String::new(),
    };
    if fraction > 0.0 {
        out.push('.');
        // Digits until the rest is smaller than the number's own precision.
        let next = f64::from_bits(n.abs().to_bits() + 1);
        let mut delta = (0.5 * (next - n.abs())).max(f64::from_bits(1));
        let mut digits: Vec<u32> = Vec::new();
        loop {
            fraction *= radix as f64;
            delta *= radix as f64;
            let d = fraction as u32;
            digits.push(d);
            fraction -= d as f64;
            if (fraction > 0.5 || (fraction == 0.5 && d & 1 == 1)) && fraction + delta > 1.0 {
                // Round up, carrying as far as needed.
                while let Some(d) = digits.pop() {
                    if d + 1 < radix {
                        digits.push(d + 1);
                        break;
                    }
                }
                break;
            }
            if fraction < delta || digits.len() > 1100 {
                break;
            }
        }
        out.extend(digits.into_iter().map(digit));
        if out.ends_with('.') {
            out.pop();
        }
    }
    if n < 0.0 {
        out.insert(0, '-');
    }
    out
}

/// The longest prefix that is a decimal literal, as `parseFloat` reads it.
/// Returns the number and how many bytes it took.
pub fn parse_decimal_prefix(s: &[u8]) -> Option<(f64, usize)> {
    let mut i = 0;
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    if matches!(at(0), b'+' | b'-') {
        i = 1;
    }
    if s[i..].starts_with(b"Infinity") {
        return Some((if at(0) == b'-' { f64::NEG_INFINITY } else { f64::INFINITY }, i + 8));
    }
    let start = i;
    while at(i).is_ascii_digit() {
        i += 1;
    }
    let mut count = i - start;
    if at(i) == b'.' {
        let from = i + 1;
        let mut j = from;
        while at(j).is_ascii_digit() {
            j += 1;
        }
        count += j - from;
        if count > 0 {
            i = j;
        }
    }
    if count == 0 {
        return None;
    }
    if at(i) | 0x20 == b'e' {
        let mut j = i + 1;
        if matches!(at(j), b'+' | b'-') {
            j += 1;
        }
        if at(j).is_ascii_digit() {
            while at(j).is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let text = std::str::from_utf8(&s[..i]).ok()?;
    text.parse().ok().map(|n| (n, i))
}

/// `StringToNumber`.
pub fn from_str(s: &Str) -> f64 {
    let s = s.trim(true, true);
    let Str::Narrow(b) = &s else { return f64::NAN };
    if b.is_empty() {
        return 0.0;
    }
    if b.len() <= 9 && b.iter().all(u8::is_ascii_digit) {
        return b.iter().fold(0u32, |n, c| n * 10 + (c - b'0') as u32) as f64;
    }
    // Few digits with a point: both parts are exact, so one division is.
    if b.len() <= 16 {
        let (mut n, mut after, mut digits) = (0u64, None, 0);
        for &c in b.iter() {
            match c {
                b'0'..=b'9' => {
                    n = n * 10 + (c - b'0') as u64;
                    digits += 1;
                }
                b'.' if after.is_none() => after = Some(digits),
                _ => {
                    digits = 0;
                    break;
                }
            }
        }
        if digits > 0 && n < 1 << 53 {
            const TENS: [f64; 16] = [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15];
            let places = after.map_or(0, |a| digits - a);
            if places < 16 {
                return n as f64 / TENS[places];
            }
        }
    }
    if b[0] == b'0' && b.len() > 2 {
        let radix = match b[1] | 0x20 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 0,
        };
        if radix != 0 {
            let digits = std::str::from_utf8(&b[2..]).unwrap_or("?");
            if digits.chars().all(|c| c.is_digit(radix)) {
                return crate::lexer::parse_radix(digits, radix);
            }
            return f64::NAN;
        }
    }
    match parse_decimal_prefix(b) {
        Some((n, len)) if len == b.len() => n,
        _ => f64::NAN,
    }
}

/// `ToInt32`.
pub fn to_int32(n: f64) -> i32 {
    let i = n as i32;
    if i as f64 == n {
        return i;
    }
    if n.abs() < 9e18 {
        return n as i64 as i32;
    }
    if !n.is_finite() {
        return 0;
    }
    let m = n.trunc() % 4294967296.0;
    (if m < 0.0 { m + 4294967296.0 } else { m }) as u32 as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        for (n, s) in [
            (0.1, "0.1"),
            (1e21, "1e+21"),
            (123456789012345680000.0, "123456789012345680000"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (-1.5e300, "-1.5e+300"),
            (5e-324, "5e-324"),
            (100.0, "100"),
        ] {
            assert_eq!(to_string(n), s);
        }
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(-1.5, 0), "-2");
        assert_eq!(to_fixed(0.0, 2), "0.00");
        assert_eq!(to_fixed(123.456, 1), "123.5");
        assert_eq!(to_fixed(0.000001, 7), "0.0000010");
        assert_eq!(to_fixed(-0.0000001, 2), "-0.00");
        assert_eq!(to_fixed(0.5, 0), "1");
        assert_eq!(to_fixed(0.4, 0), "0");
        assert_eq!(to_fixed(99.99, 1), "100.0");
        assert_eq!(to_precision(123.456, 4), "123.5");
        assert_eq!(to_precision(0.000001, 7), "0.000001000000");
        assert_eq!(to_precision(123456.0, 2), "1.2e+5");
        assert_eq!(to_precision(99.99, 3), "100");
        assert_eq!(to_exponential(123456.0, Some(2)), "1.23e+5");
        assert_eq!(to_exponential(0.0, None), "0e+0");
        assert_eq!(to_radix(255.0, 16), "ff");
        assert_eq!(to_radix(0.5, 2), "0.1");
        assert_eq!(to_radix(-255.5, 16), "-ff.8");
    }

    #[test]
    fn parses() {
        for (s, n) in [("  12  ", 12.0), ("0x1F", 31.0), ("1e3", 1000.0), ("", 0.0), (".5", 0.5), ("-Infinity", f64::NEG_INFINITY)] {
            assert_eq!(from_str(&s.into()), n);
        }
        for s in ["1a", "0x", "1_0", "e5", "."] {
            assert!(from_str(&s.into()).is_nan(), "{s}");
        }
        assert_eq!(to_int32(4294967297.0), 1);
        assert_eq!(to_int32(-1.5), -1);
        assert_eq!(to_int32(2147483648.0), i32::MIN);
    }
}
