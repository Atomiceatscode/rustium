//! Finds the tags of a page that ask for scripts and style sheets, long before
//! the parser gets to them. It only has to be right about ordinary markup.

/// The tags that matter, one after the other, without all that is between them.
pub(crate) fn tags(html: &str) -> String {
    const WANTED: [&str; 4] = ["script", "link", "meta", "base"];
    // What is in these is text, or not part of the page.
    const SKIPPED: [&str; 9] = ["script", "style", "textarea", "title", "noscript", "template", "xmp", "iframe", "noembed"];
    let b = html.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while let Some(at) = html[i..].find('<').map(|k| i + k) {
        if b[at..].starts_with(b"<!--") {
            let Some(end) = html[at + 4..].find("-->") else { break };
            i = at + 4 + end + 3;
            continue;
        }
        let name = b[at + 1..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
        let is = |w: &&str| html.is_char_boundary(at + 1 + name) && html[at + 1..at + 1 + name].eq_ignore_ascii_case(w);
        if name == 0 || name > 8 {
            i = at + 1;
            continue;
        }
        let (wanted, skipped) = (WANTED.iter().any(|w| is(w)), SKIPPED.iter().find(|w| is(w)));
        if !wanted && skipped.is_none() {
            i = at + 1 + name;
            continue;
        }
        let mut quote = None;
        let Some(end) = b[at..].iter().position(|&c| {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == b'"' || c == b'\'' => quote = Some(c),
                None => return c == b'>',
            }
            false
        }) else { break };
        i = at + end + 1;
        if wanted {
            out.push_str(&html[at..i]);
        }
        if let Some(s) = skipped {
            if wanted {
                out.push_str("</script>");
            }
            match closing(&b[i..], s) {
                Some(k) => i += k,
                None => break,
            }
        }
    }
    out
}

/// Where an end tag starts.
fn closing(b: &[u8], name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(k) = b[from..].iter().position(|&c| c == b'<') {
        let at = from + k;
        if b.get(at + 1) == Some(&b'/') && b.get(at + 2..at + 2 + name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes())) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_tags() {
        let all = super::tags("<!doctype html><!-- <script src=no> --><LINK rel=stylesheet href='a>b'><p>é<b>x</b><script src=a.js>\"<link href=no>\"</script><noscript><link href=no></noscript><meta x><template><script src=no></script></template><base href=/>");
        assert_eq!(all, "<LINK rel=stylesheet href='a>b'><script src=a.js></script><meta x><base href=/>");
        assert_eq!(super::tags("<p>a < b <script src=x"), "");
    }
}
