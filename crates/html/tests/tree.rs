//! Runs the html5lib-format tree construction corpus from web-platform-tests.

use rustium_dom::{Document, Namespace, NodeData, NodeId};
use std::fmt::Write;

#[derive(Default)]
struct Case {
    data: String,
    expected: String,
    fragment: Option<String>,
    script: Option<bool>,
}

fn parse_cases(src: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut cur: Option<Case> = None;
    let mut section = "";
    for line in src.split('\n') {
        if line == "#data" {
            cases.extend(cur.take());
            cur = Some(Case::default());
            section = "data";
            continue;
        }
        let Some(c) = cur.as_mut() else { continue };
        match line {
            "#errors" | "#new-errors" | "#document" if section != "document" || line == "#document" => {
                section = &line[1..]
            }
            "#description" => section = "description",
            "#document-fragment" => section = "fragment",
            "#script-on" => c.script = Some(true),
            "#script-off" => c.script = Some(false),
            _ => match section {
                "data" => {
                    c.data.push_str(line);
                    c.data.push('\n');
                }
                "document" => {
                    c.expected.push_str(line);
                    c.expected.push('\n');
                }
                "fragment" => {
                    c.fragment = Some(line.to_string());
                    section = "";
                }
                _ => {}
            },
        }
    }
    cases.extend(cur);
    for c in &mut cases {
        c.data.pop();
        c.expected.truncate(c.expected.trim_end_matches('\n').len());
    }
    cases
}

fn dump(doc: &Document, id: NodeId, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    match &doc.node(id).data {
        NodeData::Document | NodeData::Fragment | NodeData::Shadow(_) => {}
        NodeData::Doctype(d) => {
            let rustium_dom::Doctype { name, public_id, system_id } = &**d;
            let _ = if public_id.is_empty() && system_id.is_empty() {
                writeln!(out, "| {pad}<!DOCTYPE {name}>")
            } else {
                writeln!(out, "| {pad}<!DOCTYPE {name} \"{public_id}\" \"{system_id}\">")
            };
        }
        NodeData::Comment(c) => drop(writeln!(out, "| {pad}<!-- {c} -->")),
        NodeData::ProcessingInstruction { target, data } => drop(writeln!(out, "| {pad}<?{target} {data}?>")),
        NodeData::Text(t) => drop(writeln!(out, "| {pad}\"{t}\"")),
        NodeData::Element(e) => {
            let ns = match e.ns {
                Namespace::Html => "",
                Namespace::Svg => "svg ",
                Namespace::MathMl => "math ",
                _ => "",
            };
            let _ = writeln!(out, "| {pad}<{ns}{}>", e.name);
            let mut attrs: Vec<_> = e
                .attrs
                .iter()
                .map(|a| (a.prefix.as_ref().map(|p| format!("{p} ")).unwrap_or_default() + &a.name, &a.value))
                .collect();
            attrs.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            for (n, v) in attrs {
                let _ = writeln!(out, "| {pad}  {n}=\"{v}\"");
            }
            if let Some(t) = e.template {
                let _ = writeln!(out, "| {pad}  content");
                doc.children(t).iter().for_each(|&c| dump(doc, c, depth + 2, out));
            }
        }
    }
    doc.children(id).iter().for_each(|&c| dump(doc, c, depth + 1, out));
}

fn run(case: &Case, scripting: bool) -> String {
    let (doc, root) = match &case.fragment {
        None => (rustium_html::parse(&case.data, scripting), Document::ROOT),
        Some(ctx) => {
            let (ns, name) = match ctx.split_once(' ') {
                Some(("svg", n)) => (Namespace::Svg, n),
                Some(("math", n)) => (Namespace::MathMl, n),
                _ => (Namespace::Html, ctx.as_str()),
            };
            rustium_html::parse_fragment(&case.data, scripting, ns, name, vec![], false)
        }
    };
    let mut out = String::new();
    doc.children(root).iter().for_each(|&c| dump(&doc, c, 0, &mut out));
    out.truncate(out.trim_end_matches('\n').len());
    out
}

#[test]
fn wpt_tree_construction() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/wpt-html-parsing");
    let (mut pass, mut total, mut needs_js) = (0, 0, 0);
    let mut failures = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "dat")) {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let cases = parse_cases(&String::from_utf8(std::fs::read(path).unwrap()).unwrap());
        // scripted_*.dat expects scripts to mutate the tree while parsing.
        if file.starts_with("scripted_") {
            needs_js += cases.len();
            continue;
        }
        for case in &cases {
            let modes = match case.script {
                Some(s) => vec![s],
                None => vec![false, true],
            };
            for s in modes {
                total += 1;
                let got = std::panic::catch_unwind(|| run(case, s)).unwrap_or_else(|_| "PANIC".into());
                if got == case.expected {
                    pass += 1;
                } else {
                    failures.push(format!(
                        "=== {file} (scripting {s}, fragment {:?})\n{}\n--- want\n{}\n--- got\n{got}",
                        case.fragment, case.data, case.expected
                    ));
                }
            }
        }
    }
    println!("WPT tree construction: {pass}/{total} ({needs_js} skipped: need script execution)");
    assert!(failures.is_empty(), "{} failures\n{}", failures.len(), failures[..failures.len().min(12)].join("\n"));
}
