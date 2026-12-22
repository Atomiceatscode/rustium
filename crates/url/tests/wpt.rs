//! Runs the web-platform-tests URL corpus (`urltestdata.json`).

use rustium_url::Url;
use serde_json::Value;

#[test]
fn urltestdata() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/wpt-url/urltestdata.json");
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let (mut pass, mut total) = (0, 0);
    let mut failures = Vec::new();
    for case in cases.iter().filter(|c| c.is_object()) {
        total += 1;
        let input = case["input"].as_str().unwrap();
        let base = case["base"].as_str();
        let got = match base {
            None => Url::parse(input),
            Some(b) => Url::parse(b).and_then(|b| b.join(input)),
        };
        let expected = (!case["failure"].as_bool().unwrap_or(false)).then(|| case["href"].as_str().unwrap());
        let got = got.ok().map(|u| u.to_string());
        if got.as_deref() == expected {
            pass += 1;
        } else {
            failures.push(format!("{input:?} base {base:?}\n   want {expected:?}\n   got  {got:?}"));
        }
    }
    println!("WPT urltestdata: {pass}/{total}");
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}
