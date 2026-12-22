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

/// Runs the corpus for the setters of the `URL` interface (`setters_tests.json`).
#[test]
fn setters() {
    use rustium_url::Part;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/wpt-url/setters_tests.json");
    let text = std::fs::read_to_string(path).expect("missing setters_tests.json");
    let all: serde_json::Value = serde_json::from_str(&text).unwrap();
    let (mut total, mut failed) = (0, Vec::new());
    for (name, cases) in all.as_object().unwrap() {
        let Some(part) = Part::from_name(name) else { continue };
        for case in cases.as_array().unwrap() {
            let Some(href) = case["href"].as_str() else { continue };
            let value = case["new_value"].as_str().unwrap();
            let mut url = Url::parse(href).unwrap();
            url.set_part(part, value);
            total += 1;
            for (key, want) in case["expected"].as_object().unwrap() {
                let got = match Part::from_name(key) {
                    Some(p) => url.part(p),
                    None => url.to_string(),
                };
                if Some(got.as_str()) != want.as_str() {
                    failed.push(format!("<{href}>.{name} = {value:?}: {key} is {got:?}, not {want}"));
                    break;
                }
            }
        }
    }
    println!("WPT setters: {}/{total}", total - failed.len());
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
