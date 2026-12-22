//! Runs the html5lib-tests tokenizer corpus.

use rustium_html::tokenizer::{State, Token, Tokenizer};
use serde_json::{json, Value};

fn state(name: &str) -> State {
    match name {
        "Data state" => State::Data,
        "PLAINTEXT state" => State::Plaintext,
        "RCDATA state" => State::Rcdata,
        "RAWTEXT state" => State::Rawtext,
        "Script data state" => State::ScriptData,
        "CDATA section state" => State::CdataSection,
        s => panic!("unknown state {s}"),
    }
}

/// Decodes `\uXXXX`; returns None for lone surrogates, which cannot reach a
/// tokenizer that takes Unicode scalar values.
fn unescape(s: &str) -> Option<String> {
    let mut units = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find("\\u") {
        units.extend(rest[..i].encode_utf16());
        units.push(u16::from_str_radix(&rest[i + 2..i + 6], 16).unwrap());
        rest = &rest[i + 6..];
    }
    units.extend(rest.encode_utf16());
    String::from_utf16(&units).ok()
}

fn unescape_value(v: &Value) -> Option<Value> {
    Some(match v {
        Value::String(s) => Value::String(unescape(s)?),
        Value::Array(a) => Value::Array(a.iter().map(unescape_value).collect::<Option<_>>()?),
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, v)| Some((unescape(k)?, unescape_value(v)?))).collect::<Option<_>>()?)
        }
        v => v.clone(),
    })
}

fn run(input: &str, st: State, last: Option<&str>) -> Vec<Value> {
    let mut t = Tokenizer::new(input);
    t.state = st;
    t.last_start_tag = last.unwrap_or("").to_string();
    let mut out: Vec<Value> = Vec::new();
    let mut text = String::new();
    loop {
        let tok = t.next_token();
        if let Token::Char(c) = tok {
            text.push(c);
            continue;
        }
        if !text.is_empty() {
            out.push(json!(["Character", std::mem::take(&mut text)]));
        }
        out.push(match tok {
            Token::Eof => return out,
            Token::Char(_) => unreachable!(),
            Token::Doctype(d) => json!(["DOCTYPE", d.name, d.public_id, d.system_id, !d.force_quirks]),
            Token::Comment(c) => json!(["Comment", c]),
            Token::ProcessingInstruction { target, data } => json!(["ProcessingInstruction", target, data]),
            Token::End(t) => json!(["EndTag", t.name]),
            Token::Start(t) => {
                let attrs: serde_json::Map<_, _> =
                    t.attrs.iter().map(|a| (a.name.clone(), a.value.clone().into())).collect();
                if t.self_closing {
                    json!(["StartTag", t.name, attrs, true])
                } else {
                    json!(["StartTag", t.name, attrs])
                }
            }
        });
    }
}

#[test]
fn html5lib_tokenizer() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/html5lib-tests/tokenizer");
    let (mut pass, mut total, mut skipped) = (0, 0, 0);
    let mut failures = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let json: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        // `xmlViolationTests` cover XML infoset coercion, which browsers do not do.
        let Some(tests) = json["tests"].as_array() else { continue };
        for test in tests {
            let escaped = test["doubleEscaped"].as_bool().unwrap_or(false);
            let decode = |v: &Value| if escaped { unescape_value(v) } else { Some(v.clone()) };
            let (Some(input), Some(want)) = (decode(&test["input"]), decode(&test["output"])) else {
                skipped += 1;
                continue;
            };
            let states: Vec<&str> = match test["initialStates"].as_array() {
                Some(a) => a.iter().map(|s| s.as_str().unwrap()).collect(),
                None => vec!["Data state"],
            };
            for s in states {
                total += 1;
                let got = Value::Array(run(input.as_str().unwrap(), state(s), test["lastStartTag"].as_str()));
                if got == want {
                    pass += 1;
                } else {
                    failures.push(format!("{file} [{s}] {}\n  in   {input}\n  want {want}\n  got  {got}", test["description"]));
                }
            }
        }
    }
    println!("html5lib tokenizer: {pass}/{total} ({skipped} skipped: lone surrogates)");
    assert!(failures.is_empty(), "{} failures\n{}", failures.len(), failures[..failures.len().min(25)].join("\n"));
}
