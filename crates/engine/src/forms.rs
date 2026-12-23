//! Form controls: editing, toggling and submission (HTML Standard §4.10).

use crate::encoding::{encode, named, percent_encode};
use encoding_rs::Encoding;
use rustium_dom::{Document, NodeId};
use rustium_net::Request;
use rustium_url::Url;

pub fn input_type(doc: &Document, n: NodeId) -> String {
    doc.attr(n, "type").unwrap_or("text").to_ascii_lowercase()
}

fn disabled(doc: &Document, n: NodeId) -> bool {
    rustium_css::selector::is_disabled(doc, n)
}

fn set_checked(doc: &mut Document, n: NodeId, on: bool) {
    if let Some(e) = doc.element_mut(n) {
        e.state.checked = Some(on);
        e.state.soft &= !rustium_dom::SOFT_CHECK;
    }
}

/// Sets whether a checkbox or radio button is on, which turns off the others
/// of its group.
pub fn check(doc: &mut Document, n: NodeId, on: bool) {
    if on {
        regroup(doc, n);
    }
    set_checked(doc, n, on);
}

/// What a `<button>` does: one without a known type submits, unless something
/// else says what it is for.
pub fn button_type(doc: &Document, n: NodeId) -> &'static str {
    match doc.attr(n, "type").unwrap_or("").to_ascii_lowercase().as_str() {
        "submit" => "submit",
        "reset" => "reset",
        "button" => "button",
        _ if doc.attr(n, "command").is_some() || doc.attr(n, "commandfor").is_some() => "button",
        _ if doc.parent(n).is_some_and(|p| doc.is_html(p, "select")) => "button",
        _ => "submit",
    }
}

/// Turns off the other radio buttons of the group that one is in.
pub fn regroup(doc: &mut Document, n: NodeId) {
    if doc.is_html(n, "input") && input_type(doc, n) == "radio" {
        let (name, form) = (doc.attr(n, "name").map(str::to_string), form_of(doc, n));
        let root = doc.root(n);
        let others: Vec<NodeId> = doc
            .descendants(root)
            .filter(|&o| o != n && doc.is_html(o, "input") && input_type(doc, o) == "radio")
            .filter(|&o| name.as_deref().is_some_and(|n| !n.is_empty()) && doc.attr(o, "name") == name.as_deref() && form_of(doc, o) == form)
            .filter(|&o| doc.is_checked(o))
            .collect();
        for o in others {
            uncheck(doc, o);
        }
    }
}
fn uncheck(doc: &mut Document, n: NodeId) {
    if let Some(e) = doc.element_mut(n) {
        if e.state.checked.is_none() {
            e.state.soft |= rustium_dom::SOFT_CHECK;
        }
        e.state.checked = Some(false);
    }
}

// ---- options -------------------------------------------------------------

/// Notes which option a drop-down `<select>` shows by itself, before the
/// options change.
pub fn keep_option(doc: &mut Document, select: NodeId) {
    if doc.is_list_box(select) || doc.has_checked(select) {
        return;
    }
    let Some(o) = doc.selected_option(select).filter(|&o| !doc.is_checked(o)) else { return };
    if let Some(e) = doc.element_mut(o) {
        e.state.checked = Some(true);
        e.state.soft |= rustium_dom::SOFT_CHECK;
    }
}
/// Leaves one option chosen where there may only be one: the given one, or
/// the last.
pub fn single_option(doc: &mut Document, select: NodeId, option: Option<NodeId>) {
    if doc.attr(select, "multiple").is_some() {
        return;
    }
    let on: Vec<NodeId> = doc.options(select).into_iter().filter(|&o| doc.is_checked(o)).collect();
    let keep = option.or(on.last().copied());
    for o in on {
        if Some(o) != keep {
            uncheck(doc, o);
        }
    }
    unblank(doc, select);
}
pub fn unblank(doc: &mut Document, select: NodeId) {
    if doc.element(select).is_some_and(|e| e.state.soft & rustium_dom::BLANK != 0) {
        if let Some(e) = doc.element_mut(select) {
            e.state.soft &= !rustium_dom::BLANK;
        }
    }
}

/// Whether typing into the element changes its value.
pub fn is_text_field(doc: &Document, n: NodeId) -> bool {
    if disabled(doc, n) || doc.attr(n, "readonly").is_some() {
        return false;
    }
    doc.is_html(n, "textarea")
        || (doc.is_html(n, "input")
            && !matches!(
                input_type(doc, n).as_str(),
                "checkbox" | "radio" | "submit" | "reset" | "button" | "image" | "hidden" | "file" | "range" | "color"
            ))
}

pub fn value(doc: &Document, n: NodeId) -> String {
    doc.control_value(n)
}

pub fn set_value(doc: &mut Document, n: NodeId, v: &str) {
    if let Some(e) = doc.element_mut(n) {
        e.state.value = Some(v.to_string());
    }
}

pub fn form_of(doc: &Document, n: NodeId) -> Option<NodeId> {
    doc.form_of(n)
}

/// What a form sends for a name: text, or a file with its name and type.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Text(String),
    File { name: String, kind: String, bytes: Vec<u8> },
}

/// `application/x-www-form-urlencoded` serialisation (URL Standard §5.2).
fn urlencoded(entries: &[(String, String)], charset: &'static Encoding) -> String {
    let encode = |s: &str| {
        let mut out = String::new();
        // A space becomes a plus, whatever byte it is before.
        for (i, part) in s.split(' ').enumerate() {
            if i > 0 {
                out.push('+');
            }
            let keep = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'*' | b'-' | b'.' | b'_');
            percent_encode(charset, part, keep, &mut out);
        }
        out
    };
    entries.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

/// The encoding for what a form sends: the first that it accepts, or that of
/// the document.
pub fn encoding_of(doc: &Document, form: NodeId, charset: &str) -> &'static Encoding {
    let e = match doc.attr(form, "accept-charset") {
        Some(l) => l.split_ascii_whitespace().find_map(|l| Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8),
        None => named(charset),
    };
    e.output_encoding()
}

/// Line breaks as forms send them.
fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

/// Builds the navigation for submitting a form.
pub fn submit(
    doc: &Document, form: NodeId, submitter: Option<NodeId>, entries: Vec<(String, Entry)>, resolve: &dyn Fn(&str) -> Option<Url>, page: &Url, charset: &str,
) -> Option<(Url, Request)> {
    let attr = |on_button: &str, on_form: &str| {
        submitter.and_then(|s| doc.attr(s, on_button)).or_else(|| doc.attr(form, on_form)).map(str::to_string)
    };
    let action = attr("formaction", "action").filter(|a| !a.trim().is_empty());
    let mut url = match action {
        Some(a) => resolve(&a)?,
        None => page.without_fragment(),
    };
    let charset = encoding_of(doc, form, charset);
    // Only `multipart/form-data` has files; elsewhere they are their names.
    let mut texts = Vec::new();
    for (k, v) in &entries {
        texts.push((normalize(k), normalize(match v {
            Entry::Text(t) => t,
            Entry::File { name, .. } => name,
        })));
    }
    if !attr("formmethod", "method").is_some_and(|m| m.eq_ignore_ascii_case("post")) {
        url.query = Some(urlencoded(&texts, charset));
        return Some((url, Request::default()));
    }
    let kind = attr("formenctype", "enctype").unwrap_or_default().to_ascii_lowercase();
    let mut body = Vec::new();
    let put = |body: &mut Vec<u8>, s: &str| encode(charset, s, |b, _| body.push(b));
    let content_type = match kind.as_str() {
        "multipart/form-data" => {
            let boundary = "----RustiumFormBoundary7sTq9mZk2vXcLw4d";
            let quoted = |s: &str| s.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22");
            for (k, v) in &entries {
                let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"", quoted(&normalize(k)));
                match v {
                    Entry::Text(t) => put(&mut body, &format!("{head}\r\n\r\n{}\r\n", normalize(t))),
                    Entry::File { name, kind, bytes } => {
                        put(&mut body, &format!("{head}; filename=\"{}\"\r\nContent-Type: {kind}\r\n\r\n", quoted(name)));
                        body.extend_from_slice(bytes);
                        body.extend_from_slice(b"\r\n");
                    }
                }
            }
            put(&mut body, &format!("--{boundary}--\r\n"));
            format!("multipart/form-data; boundary={boundary}")
        }
        "text/plain" => {
            texts.iter().for_each(|(k, v)| put(&mut body, &format!("{k}={v}\r\n")));
            kind
        }
        _ => {
            put(&mut body, &urlencoded(&texts, charset));
            "application/x-www-form-urlencoded".to_string()
        }
    };
    let request = Request { method: "POST".into(), headers: vec![("Content-Type".into(), content_type)], body, ..Default::default() };
    Some((url, request))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(html: &str, charset: &str, entries: &[(&str, Entry)]) -> (String, Request) {
        let d = rustium_html::parse(html, false);
        let base = Url::parse("http://h/dir/page?q#f").unwrap();
        let entries = entries.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        let (url, r) = submit(&d, d.find_html("form").unwrap(), None, entries, &|u| base.join(u).ok(), &base, charset).unwrap();
        (url.to_string(), r)
    }
    fn text(s: &str) -> Entry {
        Entry::Text(s.into())
    }

    #[test]
    fn get_submission() {
        let list = [("q", text("a b&c")), ("e", text("\u{e9}")), ("t", text("x\ny"))];
        assert_eq!(send("<form action='/s?old=1'>", "UTF-8", &list).0, "http://h/s?q=a+b%26c&e=%C3%A9&t=x%0D%0Ay");
        let list = [("a", text("\u{e9} \u{3042}"))];
        assert_eq!(send("<form action=/p>", "windows-1252", &list).0, "http://h/p?a=%E9+%26%2312354%3B");
        assert_eq!(send("<form action=/p accept-charset='x Shift_JIS'>", "UTF-8", &list).0, "http://h/p?a=%26%23233%3B+%82%A0");
    }

    #[test]
    fn post_submission() {
        let (url, r) = send("<form method=post>", "UTF-8", &[("a", text("1"))]);
        assert_eq!((url.as_str(), r.method.as_str(), &r.body[..]), ("http://h/dir/page?q", "POST", &b"a=1"[..]));
        let file = Entry::File { name: "f\".txt".into(), kind: "text/plain".into(), bytes: vec![1, 2] };
        let (_, r) = send("<form method=post enctype=multipart/form-data>", "UTF-8", &[("a", file)]);
        let body = String::from_utf8(r.body).unwrap();
        assert!(body.contains("name=\"a\"; filename=\"f%22.txt\"\r\nContent-Type: text/plain\r\n\r\n\x01\x02\r\n--"));
    }
}
