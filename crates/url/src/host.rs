//! Host parsing and serialisation (URL Standard §3).

use crate::{c0_set, percent_decode, percent_encode, ParseError};
use idna::uts46::{AsciiDenyList, DnsLength, Hyphens, Uts46};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    Domain(String),
    Ipv4(u32),
    Ipv6([u16; 8]),
    Opaque(String),
    Empty,
}

fn forbidden_host(c: char) -> bool {
    matches!(
        c,
        '\0' | '\t' | '\n' | '\r' | ' ' | '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|'
    )
}
fn forbidden_domain(c: char) -> bool {
    forbidden_host(c) || c < ' ' || matches!(c, '%' | '\x7f')
}

impl Host {
    pub fn parse(input: &str, opaque: bool) -> Result<Host, ParseError> {
        if let Some(v6) = input.strip_prefix('[') {
            return parse_ipv6(v6.strip_suffix(']').ok_or(ParseError)?).map(Host::Ipv6).ok_or(ParseError);
        }
        if opaque {
            if input.is_empty() {
                return Ok(Host::Empty);
            }
            if input.contains(forbidden_host) {
                return Err(ParseError);
            }
            return Ok(Host::Opaque(percent_encode(input, c0_set)));
        }
        let decoded = percent_decode(input.as_bytes());
        let domain = String::from_utf8_lossy(&decoded);
        // ASCII domains skip UTS #46 validity checks for web compatibility.
        let ascii = if domain.is_ascii() {
            domain.to_ascii_lowercase()
        } else {
            Uts46::new()
                .to_ascii(domain.as_bytes(), AsciiDenyList::EMPTY, Hyphens::Allow, DnsLength::Ignore)
                .map_err(|_| ParseError)?
                .into_owned()
        };
        if ascii.is_empty() || ascii.contains(forbidden_domain) {
            return Err(ParseError);
        }
        if ends_in_number(&ascii) {
            return parse_ipv4(&ascii).map(Host::Ipv4).ok_or(ParseError);
        }
        Ok(Host::Domain(ascii))
    }
}

fn ends_in_number(s: &str) -> bool {
    let mut parts: Vec<&str> = s.split('.').collect();
    if parts.last() == Some(&"") {
        if parts.len() == 1 {
            return false;
        }
        parts.pop();
    }
    let last = parts[parts.len() - 1];
    (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit())) || ipv4_number(last).is_some()
}

/// Parses one IPv4 part. Values too large to matter saturate.
fn ipv4_number(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let (digits, radix) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (h, 16)
    } else if s.len() >= 2 && s.starts_with('0') {
        (&s[1..], 8)
    } else {
        (s, 10)
    };
    digits.chars().try_fold(0u64, |n, c| {
        c.to_digit(radix).map(|d| n.saturating_mul(radix as u64).saturating_add(d as u64))
    })
}

fn parse_ipv4(s: &str) -> Option<u32> {
    let mut parts: Vec<&str> = s.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return None;
    }
    let mut nums = parts.iter().map(|p| ipv4_number(p)).collect::<Option<Vec<_>>>()?;
    let last = nums.pop()?;
    if nums.iter().any(|&n| n > 255) || last >= 256u64.pow(4 - nums.len() as u32) {
        return None;
    }
    Some(nums.iter().enumerate().fold(last, |a, (i, &n)| a + n * 256u64.pow(3 - i as u32)) as u32)
}

fn parse_ipv6(s: &str) -> Option<[u16; 8]> {
    let s: Vec<char> = s.chars().collect();
    let at = |i: usize| s.get(i).copied();
    let mut addr = [0u16; 8];
    let mut piece = 0;
    let mut compress = None;
    let mut p = 0;
    if at(0) == Some(':') {
        if at(1) != Some(':') {
            return None;
        }
        p = 2;
        piece = 1;
        compress = Some(1);
    }
    while let Some(c) = at(p) {
        if piece == 8 {
            return None;
        }
        if c == ':' {
            if compress.is_some() {
                return None;
            }
            p += 1;
            piece += 1;
            compress = Some(piece);
            continue;
        }
        let (mut value, mut len) = (0u32, 0);
        while let Some(d) = at(p).and_then(|c| c.to_digit(16)).filter(|_| len < 4) {
            value = value * 16 + d;
            p += 1;
            len += 1;
        }
        match at(p) {
            Some('.') => {
                if len == 0 || piece > 6 {
                    return None;
                }
                p -= len;
                let mut seen = 0;
                while at(p).is_some() {
                    if seen > 0 {
                        if at(p) != Some('.') || seen >= 4 {
                            return None;
                        }
                        p += 1;
                    }
                    let mut v: Option<u32> = None;
                    while let Some(d) = at(p).and_then(|c| c.to_digit(10)) {
                        v = Some(match v {
                            None => d,
                            Some(0) => return None,
                            Some(n) => n * 10 + d,
                        });
                        if v > Some(255) {
                            return None;
                        }
                        p += 1;
                    }
                    addr[piece] = addr[piece] * 256 + v? as u16;
                    seen += 1;
                    if seen == 2 || seen == 4 {
                        piece += 1;
                    }
                }
                if seen != 4 {
                    return None;
                }
                break;
            }
            Some(':') => {
                p += 1;
                at(p)?;
            }
            Some(_) => return None,
            None => {}
        }
        addr[piece] = value as u16;
        piece += 1;
    }
    match compress {
        Some(c) => {
            let mut swaps = piece - c;
            piece = 7;
            while piece != 0 && swaps > 0 {
                addr.swap(piece, c + swaps - 1);
                piece -= 1;
                swaps -= 1;
            }
        }
        None if piece != 8 => return None,
        None => {}
    }
    Some(addr)
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Host::Domain(s) | Host::Opaque(s) => f.write_str(s),
            Host::Empty => Ok(()),
            Host::Ipv4(a) => write!(f, "{}", std::net::Ipv4Addr::from(*a)),
            Host::Ipv6(a) => {
                // Longest run of two or more zero pieces; the first one wins ties.
                let (mut best, mut best_len, mut i) = (None, 1, 0);
                while i < 8 {
                    let len = a[i..].iter().take_while(|&&x| x == 0).count();
                    if len > best_len {
                        (best, best_len) = (Some(i), len);
                    }
                    i += len.max(1);
                }
                f.write_str("[")?;
                let mut i = 0;
                while i < 8 {
                    if best == Some(i) {
                        f.write_str(if i == 0 { "::" } else { ":" })?;
                        i += best_len;
                        continue;
                    }
                    write!(f, "{:x}", a[i])?;
                    if i != 7 {
                        f.write_str(":")?;
                    }
                    i += 1;
                }
                f.write_str("]")
            }
        }
    }
}
