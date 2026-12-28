//! What the Sanitizer API lets through (HTML Standard §8.6).

use rustium_dom::{Attribute, Namespace};
use rustium_dom::quick::{HashMap, HashSet};

/// Names with their namespaces.
type Names = HashSet<(Namespace, String)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Keep,
    /// The element goes with everything in it.
    Remove,
    /// Only what is in the element stays.
    Unwrap,
}

/// What an element that is allowed says about its attributes.
#[derive(Debug, Default)]
struct Rule {
    allow: Option<Names>,
    remove: Names,
}

/// A configuration that markup is sanitized with while it is parsed.
#[derive(Debug, Default)]
pub struct Sieve {
    elements: Option<HashMap<(Namespace, String), Rule>>,
    remove: Names,
    unwrap: Names,
    attributes: Option<Names>,
    remove_attributes: Names,
    /// Targets of processing instructions, and whether they are the ones that
    /// may stay.
    targets: (bool, HashSet<String>),
    comments: bool,
    data: bool,
    javascript: bool,
}

fn names(text: &str) -> Names {
    let one = |t: &str| {
        let (ns, name) = t.split_once('\u{5}')?;
        Some((namespace(ns)?, name.to_string()))
    };
    text.split('\u{4}').filter_map(one).collect()
}
fn list(text: &str) -> Option<Names> {
    text.strip_prefix('+').map(names)
}
fn namespace(uri: &str) -> Option<Namespace> {
    use Namespace::*;
    if uri.is_empty() {
        return Some(Null);
    }
    [Html, MathMl, Svg, XLink, Xml, Xmlns].into_iter().find(|n| n.uri() == Some(uri))
}

/// Whether an address is code.
pub fn is_javascript(url: &str) -> bool {
    let url = url.trim_start_matches(|c| c <= ' ');
    let mut rest = url.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r'));
    "javascript:".chars().all(|c| rest.next().is_some_and(|r| r.to_ascii_lowercase() == c))
}

impl Sieve {
    /// Reads what the script side writes: parts between U+0001, names between
    /// U+0004, and U+0005 after a namespace. A list that exists begins with a
    /// plus sign.
    pub fn read(text: &str) -> Self {
        let parts: Vec<&str> = text.split('\u{1}').collect();
        let part = |i: usize| parts.get(i).copied().unwrap_or("");
        let element = |t: &str| {
            let mut l = t.split('\u{3}');
            let key = names(l.next()?).into_iter().next()?;
            let allow = l.next().and_then(list);
            let remove = l.next().and_then(list).unwrap_or_default();
            Some((key, Rule { allow, remove }))
        };
        Self {
            elements: part(1).strip_prefix('+').map(|t| t.split('\u{2}').filter_map(element).collect()),
            remove: list(part(2)).unwrap_or_default(),
            unwrap: list(part(3)).unwrap_or_default(),
            attributes: list(part(4)),
            remove_attributes: list(part(5)).unwrap_or_default(),
            targets: (part(6).starts_with('+'), part(6).get(1..).unwrap_or("").split('\u{4}').map(str::to_string).collect()),
            comments: part(0).contains('c'),
            data: part(0).contains('d'),
            javascript: part(0).contains('j'),
        }
    }

    pub fn comments(&self) -> bool {
        self.comments
    }
    pub fn target(&self, target: &str) -> bool {
        self.targets.1.contains(target) == self.targets.0
    }
    pub fn action(&self, ns: Namespace, name: &str) -> Action {
        let key = (ns, name.to_string());
        if self.unwrap.contains(&key) {
            return Action::Unwrap;
        }
        let gone = match &self.elements {
            Some(l) => !l.contains_key(&key),
            None => self.remove.contains(&key),
        };
        if gone { Action::Remove } else { Action::Keep }
    }
    /// Whether an element may have an attribute.
    pub fn allows(&self, ns: Namespace, name: &str, a: &Attribute) -> bool {
        // Attributes of SVG keep their prefix in the name as well.
        let local = a.name.rsplit_once(':').filter(|_| a.ns != Namespace::Null).map_or(a.name.as_str(), |n| n.1);
        let key = (a.ns, local.to_string());
        let rule = self.elements.as_ref().and_then(|l| l.get(&(ns, name.to_string())));
        let own = rule.and_then(|r| r.allow.as_ref());
        if rule.is_some_and(|r| r.remove.contains(&key)) {
            return false;
        }
        if let Some(l) = &self.attributes {
            let data = self.data && a.ns == Namespace::Null && local.starts_with("data-");
            if !l.contains(&key) && !own.is_some_and(|l| l.contains(&key)) && !data {
                return false;
            }
        } else if own.is_some_and(|l| !l.contains(&key)) || self.remove_attributes.contains(&key) {
            return false;
        }
        if self.javascript {
            return true;
        }
        let linked = matches!(a.ns, Namespace::Null | Namespace::XLink) && local == "href";
        let leads = match ns {
            Namespace::Html => a.ns == Namespace::Null && matches!((name, local), ("a" | "area" | "base", "href") | ("button" | "input", "formaction") | ("form", "action")),
            Namespace::Svg => name == "a" && linked,
            Namespace::MathMl => linked,
            _ => false,
        };
        if leads && is_javascript(&a.value) {
            return false;
        }
        let animates = ns == Namespace::Svg && matches!(name, "animate" | "animateTransform" | "set");
        !(animates && a.ns == Namespace::Null && local == "attributeName" && matches!(a.value.as_str(), "href" | "xlink:href"))
    }
}
