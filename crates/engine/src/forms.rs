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
        e.state.indeterminate = false;
    }
}

/// Sets whether a checkbox or radio button is on, which turns off the others
/// of its group.
pub fn check(doc: &mut Document, n: NodeId, on: bool) {
    if on && input_type(doc, n) == "radio" {
        let (name, form) = (doc.attr(n, "name").map(str::to_string), form_of(doc, n));
        let root = doc.root(n);
        let others: Vec<NodeId> = doc
            .descendants(root)
            .filter(|&o| o != n && doc.is_html(o, "input") && input_type(doc, o) == "radio")
            .filter(|&o| name.is_some() && doc.attr(o, "name") == name.as_deref() && form_of(doc, o) == form)
            .filter(|&o| doc.is_checked(o))
            .collect();
        for o in others {
            set_checked(doc, o, false);
        }
    }
    set_checked(doc, n, on);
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
    if let Some(id) = doc.attr(n, "form") {
        return doc.descendants(doc.page).find(|&f| doc.is_html(f, "form") && doc.attr(f, "id") == Some(id));
    }
    let mut cur = doc.parent(n);
    while let Some(p) = cur {
        if doc.is_html(p, "form") {
            return Some(p);
        }
        cur = doc.parent(p);
    }
    None
}

/// The name-value pairs a form submits.
fn entries(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for n in doc.descendants(doc.page) {
        let Some(e) = doc.element(n) else { continue };
        if !["input", "button", "select", "textarea"].iter().any(|t| e.is_html(t)) {
            continue;
        }
        if disabled(doc, n) || form_of(doc, n) != Some(form) {
            continue;
        }
        let Some(name) = e.attr("name").filter(|s| !s.is_empty()) else { continue };
        let mut push = |v: String| out.push((name.to_string(), v));
        match e.name.as_str() {
            "select" => {
                let chosen: Vec<NodeId> = if e.attr("multiple").is_some() {
                    doc.options(n).into_iter().filter(|&o| doc.is_checked(o)).collect()
                } else {
                    doc.selected_option(n).into_iter().collect()
                };
                for o in chosen {
                    let text = || doc.text_content(o).split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                    push(doc.attr(o, "value").map_or_else(text, str::to_string));
                }
            }
            "textarea" => push(value(doc, n).replace("\r\n", "\n").replace('\n', "\r\n")),
            "button" if submitter == Some(n) => push(value(doc, n)),
            "button" => {}
            _ => match input_type(doc, n).as_str() {
                "checkbox" | "radio" => {
                    if e.is_checked() {
                        push(e.attr("value").unwrap_or("on").to_string());
                    }
                }
                "submit" if submitter == Some(n) => push(e.attr("value").unwrap_or("Submit").to_string()),
                "submit" | "reset" | "button" | "image" => {}
                "file" => push(String::new()),
                _ => push(value(doc, n)),
            },
        }
    }
    out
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
fn encoding_of(doc: &Document, form: NodeId, charset: &str) -> &'static Encoding {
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
    doc: &Document, form: NodeId, submitter: Option<NodeId>, resolve: &dyn Fn(&str) -> Option<Url>, page: &Url, charset: &str,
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
    let mut entries = entries(doc, form, submitter);
    for (k, v) in &mut entries {
        // A field with this name tells the server what the encoding is.
        if k.eq_ignore_ascii_case("_charset_") && v.is_empty() {
            *v = charset.name().into();
        }
        (*k, *v) = (normalize(k), normalize(v));
    }
    if !attr("formmethod", "method").is_some_and(|m| m.eq_ignore_ascii_case("post")) {
        url.query = Some(urlencoded(&entries, charset));
        return Some((url, Request::default()));
    }
    let kind = attr("formenctype", "enctype").unwrap_or_default().to_ascii_lowercase();
    let mut body = Vec::new();
    let mut put = |s: &str| encode(charset, s, |b, _| body.push(b));
    let content_type = match kind.as_str() {
        "multipart/form-data" => {
            let boundary = "----RustiumFormBoundary7sTq9mZk2vXcLw4d";
            for (k, v) in &entries {
                let k = k.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22");
                put(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"));
            }
            put(&format!("--{boundary}--\r\n"));
            format!("multipart/form-data; boundary={boundary}")
        }
        "text/plain" => {
            entries.iter().for_each(|(k, v)| put(&format!("{k}={v}\r\n")));
            kind
        }
        _ => {
            put(&urlencoded(&entries, charset));
            "application/x-www-form-urlencoded".to_string()
        }
    };
    let request = Request { method: "POST".into(), headers: vec![("Content-Type".into(), content_type)], body, ..Default::default() };
    Some((url, request))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<form action='/s?old=1'><input name=q value='a b&c'><input name=e value=\u{e9}>\
        <input type=checkbox name=on checked><input type=checkbox name=off>\
        <input type=radio name=r value=1 checked><input type=radio name=r value=2 id=r2>\
        <select name=s><option>One <option value=2>Two</select><textarea name=t>x\ny</textarea>\
        <input name=no disabled value=1><button name=b value=go id=b>Go</button><button name=b2>No</button></form>";

    fn by_id(d: &Document, id: &str) -> NodeId {
        d.descendants(Document::ROOT).find(|&n| d.attr(n, "id") == Some(id)).unwrap()
    }

    #[test]
    fn get_submission() {
        let mut d = rustium_html::parse(PAGE, false);
        let base = Url::parse("http://h/dir/page").unwrap();
        let form = d.find_html("form").unwrap();
        let b = by_id(&d, "b");
        let url = |d: &Document| submit(d, form, Some(b), &|u| base.join(u).ok(), &base, "UTF-8").unwrap().0.to_string();
        assert_eq!(url(&d), "http://h/s?q=a+b%26c&e=%C3%A9&on=on&r=1&s=One&t=x%0D%0Ay&b=go");
        let r2 = by_id(&d, "r2");
        check(&mut d, r2, true);
        let select = d.find_html("select").unwrap();
        let second = d.options(select)[1];
        check(&mut d, second, true);
        assert_eq!(url(&d), "http://h/s?q=a+b%26c&e=%C3%A9&on=on&r=2&s=2&t=x%0D%0Ay&b=go");
    }

    #[test]
    fn encodings() {
        let send = |html: &str, charset: &str| {
            let d = rustium_html::parse(html, false);
            let base = Url::parse("http://h/p").unwrap();
            submit(&d, d.find_html("form").unwrap(), None, &|u| base.join(u).ok(), &base, charset).unwrap().0.to_string()
        };
        let field = "<input type=hidden name=_charset_><input name=a value='\u{e9} \u{3042}'></form>";
        assert_eq!(send(&format!("<form>{field}"), "windows-1252"), "http://h/p?_charset_=windows-1252&a=%E9+%26%2312354%3B");
        assert_eq!(send(&format!("<form accept-charset='x Shift_JIS'>{field}"), "UTF-8"), "http://h/p?_charset_=Shift_JIS&a=%26%23233%3B+%82%A0");
    }

    #[test]
    fn post_submission() {
        let d = rustium_html::parse("<form method=post><input name=a value=1></form>", false);
        let base = Url::parse("http://h/p#f").unwrap();
        let (url, r) = submit(&d, d.find_html("form").unwrap(), None, &|u| base.join(u).ok(), &base, "UTF-8").unwrap();
        assert_eq!((url.to_string().as_str(), r.method.as_str(), &r.body[..]), ("http://h/p", "POST", &b"a=1"[..]));
    }
}
