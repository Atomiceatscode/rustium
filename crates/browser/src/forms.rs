//! Form controls: editing, toggling and submission (HTML Standard §4.10).

use rustium_dom::{Attribute, Document, NodeData, NodeId};
use rustium_net::Request;
use rustium_url::Url;

pub fn set_attr(doc: &mut Document, n: NodeId, name: &str, value: Option<&str>) {
    let Some(e) = doc.element_mut(n) else { return };
    e.attrs.retain(|a| a.name != name);
    if let Some(v) = value {
        e.attrs.push(Attribute::new(name, v));
    }
}

fn input_type(doc: &Document, n: NodeId) -> String {
    doc.attr(n, "type").unwrap_or("text").to_ascii_lowercase()
}

fn disabled(doc: &Document, n: NodeId) -> bool {
    doc.attr(n, "disabled").is_some()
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
    if doc.is_html(n, "textarea") {
        return doc.text_content(n);
    }
    doc.attr(n, "value").unwrap_or("").to_string()
}

pub fn set_value(doc: &mut Document, n: NodeId, v: &str) {
    if !doc.is_html(n, "textarea") {
        return set_attr(doc, n, "value", Some(v));
    }
    for c in doc.children(n).to_vec() {
        doc.detach(c);
    }
    let t = doc.create(NodeData::Text(v.to_string()));
    doc.append(n, t);
}

pub fn form_of(doc: &Document, n: NodeId) -> Option<NodeId> {
    if let Some(id) = doc.attr(n, "form") {
        return doc.descendants(Document::ROOT).find(|&f| doc.is_html(f, "form") && doc.attr(f, "id") == Some(id));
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

/// What activating a control does.
#[derive(Debug, PartialEq)]
pub enum Activation {
    Nothing,
    Changed,
    Submit(NodeId),
}

pub fn activate(doc: &mut Document, n: NodeId) -> Activation {
    if disabled(doc, n) {
        return Activation::Nothing;
    }
    if doc.is_html(n, "select") {
        cycle_select(doc, n);
        return Activation::Changed;
    }
    let ty = if doc.is_html(n, "button") {
        doc.attr(n, "type").unwrap_or("submit").to_ascii_lowercase()
    } else {
        input_type(doc, n)
    };
    match ty.as_str() {
        "submit" | "image" => Activation::Submit(n),
        "checkbox" => {
            let on = doc.attr(n, "checked").is_some();
            set_attr(doc, n, "checked", (!on).then_some(""));
            Activation::Changed
        }
        "radio" => {
            let (name, form) = (doc.attr(n, "name").map(str::to_string), form_of(doc, n));
            let group: Vec<NodeId> = doc
                .descendants(Document::ROOT)
                .filter(|&o| doc.is_html(o, "input") && input_type(doc, o) == "radio")
                .filter(|&o| doc.attr(o, "name") == name.as_deref() && form_of(doc, o) == form)
                .collect();
            for o in group {
                set_attr(doc, o, "checked", None);
            }
            set_attr(doc, n, "checked", Some(""));
            Activation::Changed
        }
        _ => Activation::Nothing,
    }
}

fn options(doc: &Document, select: NodeId) -> Vec<NodeId> {
    doc.descendants(select).filter(|&o| doc.is_html(o, "option")).collect()
}

fn selected_index(doc: &Document, options: &[NodeId]) -> Option<usize> {
    let chosen = options.iter().rposition(|&o| doc.attr(o, "selected").is_some());
    chosen.or_else(|| options.iter().position(|&o| !disabled(doc, o)))
}

/// Without popup menus, clicking a select moves to its next option.
fn cycle_select(doc: &mut Document, select: NodeId) {
    let options = options(doc, select);
    let Some(cur) = selected_index(doc, &options) else { return };
    let next = (1..=options.len()).map(|i| (cur + i) % options.len()).find(|&i| !disabled(doc, options[i]));
    for &o in &options {
        set_attr(doc, o, "selected", None);
    }
    if let Some(i) = next {
        set_attr(doc, options[i], "selected", Some(""));
    }
}

/// The name-value pairs a form submits.
fn entries(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for n in doc.descendants(Document::ROOT) {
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
                let options = options(doc, n);
                let chosen: Vec<NodeId> = if e.attr("multiple").is_some() {
                    options.into_iter().filter(|&o| doc.attr(o, "selected").is_some()).collect()
                } else {
                    selected_index(doc, &options).map(|i| options[i]).into_iter().collect()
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
                    if e.attr("checked").is_some() {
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
fn urlencoded(entries: &[(String, String)]) -> String {
    let encode = |s: &str| {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b' ' => out.push('+'),
                b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(b as char),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    };
    entries.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

/// Builds the navigation for submitting a form.
pub fn submit(doc: &Document, form: NodeId, submitter: Option<NodeId>, base: &Url, page: &Url) -> Option<(Url, Request)> {
    let attr = |on_button: &str, on_form: &str| {
        submitter.and_then(|s| doc.attr(s, on_button)).or_else(|| doc.attr(form, on_form)).map(str::to_string)
    };
    let action = attr("formaction", "action").filter(|a| !a.trim().is_empty());
    let mut url = match action {
        Some(a) => base.join(&a).ok()?,
        None => page.without_fragment(),
    };
    let entries = entries(doc, form, submitter);
    if !attr("formmethod", "method").is_some_and(|m| m.eq_ignore_ascii_case("post")) {
        url.query = Some(urlencoded(&entries));
        return Some((url, Request::default()));
    }
    let multipart = attr("formenctype", "enctype").is_some_and(|e| e.eq_ignore_ascii_case("multipart/form-data"));
    let (content_type, body) = if multipart {
        let boundary = "----RustiumFormBoundary7sTq9mZk2vXcLw4d";
        let mut b = String::new();
        for (k, v) in &entries {
            let k = k.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22");
            b.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"));
        }
        b.push_str(&format!("--{boundary}--\r\n"));
        (format!("multipart/form-data; boundary={boundary}"), b)
    } else {
        ("application/x-www-form-urlencoded".to_string(), urlencoded(&entries))
    };
    let request = Request {
        method: "POST".into(),
        headers: vec![("Content-Type".into(), content_type)],
        body: body.into_bytes(),
        referrer: None,
    };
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
        let url = |d: &Document| submit(d, form, Some(b), &base, &base).unwrap().0.to_string();
        assert_eq!(url(&d), "http://h/s?q=a+b%26c&e=%C3%A9&on=on&r=1&s=One&t=x%0D%0Ay&b=go");
        let r2 = by_id(&d, "r2");
        assert_eq!(activate(&mut d, r2), Activation::Changed);
        let sel = d.find_html("select").unwrap();
        activate(&mut d, sel);
        assert_eq!(url(&d), "http://h/s?q=a+b%26c&e=%C3%A9&on=on&r=2&s=2&t=x%0D%0Ay&b=go");
    }

    #[test]
    fn post_submission() {
        let d = rustium_html::parse("<form method=post><input name=a value=1></form>", false);
        let base = Url::parse("http://h/p#f").unwrap();
        let (url, r) = submit(&d, d.find_html("form").unwrap(), None, &base, &base).unwrap();
        assert_eq!((url.to_string().as_str(), r.method.as_str(), &r.body[..]), ("http://h/p", "POST", &b"a=1"[..]));
    }
}
