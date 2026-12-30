//! Writing nodes as XML (DOM Parsing and Serialization §3.2).

use crate::{Document, Namespace, NodeData, NodeId};
use crate::quick::HashMap;
use std::fmt::Write;

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

/// The prefixes that stand for each namespace, the latest last.
type Prefixes = HashMap<String, Vec<String>>;

/// The prefix to use for a namespace: the wanted one if it is there.
fn prefix_for(map: &Prefixes, ns: &str, wanted: Option<&str>) -> Option<String> {
    let l = map.get(ns)?;
    l.iter().find(|p| Some(p.as_str()) == wanted).or(l.last()).cloned()
}
fn escape(v: &str) -> String {
    let v = v.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    v.replace('\t', "&#9;").replace('\n', "&#10;").replace('\r', "&#13;")
}

impl Document {
    /// XML serialization of a node.
    pub fn outer_xml(&self, id: NodeId) -> String {
        let mut out = String::new();
        let map = Prefixes::from_iter([(XML.to_string(), vec!["xml".to_string()])]);
        self.write_xml(id, "", &map, &mut 1, &mut out);
        out
    }

    fn write_xml(&self, id: NodeId, outer: &str, map: &Prefixes, next: &mut u32, out: &mut String) {
        let e = match &self.node(id).data {
            NodeData::Element(e) => e,
            NodeData::Document | NodeData::Fragment | NodeData::Shadow(_) => {
                return self.children(id).iter().for_each(|&c| self.write_xml(c, outer, map, next, out));
            }
            NodeData::Doctype(d) => {
                let crate::Doctype { name, public_id, system_id } = &**d;
                let _ = write!(out, "<!DOCTYPE {name}");
                let _ = match (public_id.is_empty(), system_id.is_empty()) {
                    (true, true) => Ok(()),
                    (true, false) => write!(out, " SYSTEM \"{system_id}\""),
                    (false, true) => write!(out, " PUBLIC \"{public_id}\""),
                    (false, false) => write!(out, " PUBLIC \"{public_id}\" \"{system_id}\""),
                };
                return out.push('>');
            }
            NodeData::Text(t) if self.cdata.contains(&id) => {
                let _ = write!(out, "<![CDATA[{t}]]>");
                return;
            }
            NodeData::Text(t) => return out.push_str(&t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")),
            _ => return self.serialize_node(id, out),
        };
        let uri = |ns| self.namespace_uri(ns).unwrap_or("");
        let ns = uri(e.ns);
        let mut map = map.clone();
        // What the attributes of the element declare.
        let mut local: HashMap<&str, &str> = HashMap::default();
        let mut default = None;
        for a in e.attrs.iter().filter(|a| a.ns == Namespace::Xmlns) {
            if a.prefix.is_none() {
                default = Some(a.value.as_str());
            } else if a.value != XML && !map.get(&a.value).is_some_and(|l| l.contains(&a.name)) {
                map.entry(a.value.clone()).or_default().push(a.name.clone());
                local.insert(&a.name, &a.value);
            }
        }
        let mut fresh = |map: &mut Prefixes, ns: &str| {
            let p = format!("ns{next}");
            *next += 1;
            map.entry(ns.to_string()).or_default().push(p.clone());
            p
        };
        let mut inner = outer;
        let mut skip_default = false;
        let first = map.len() == 1 && outer.is_empty() || self.parent(id).is_none_or(|p| self.element(p).is_none());
        let mut declared = String::new();
        let name = if outer == ns {
            skip_default = default.is_some_and(|d| !(first && d.is_empty()));
            if ns == XML { format!("xml:{}", e.name) } else { e.name.clone() }
        } else {
            let prefix = e.prefix.as_deref();
            let known = if prefix == Some("xmlns") { Some("xmlns".to_string()) } else { prefix_for(&map, ns, prefix) };
            if let Some(p) = known {
                if let Some(d) = default.filter(|&d| d != XML) {
                    inner = d;
                }
                format!("{p}:{}", e.name)
            } else if let Some(p) = prefix {
                let p = if local.contains_key(p) {
                    fresh(&mut map, ns)
                } else {
                    map.entry(ns.to_string()).or_default().push(p.to_string());
                    p.to_string()
                };
                let _ = write!(declared, " xmlns:{p}=\"{}\"", escape(ns));
                if let Some(d) = default {
                    inner = d;
                }
                format!("{p}:{}", e.name)
            } else {
                inner = ns;
                if default != Some(ns) {
                    skip_default = true;
                    let _ = write!(declared, " xmlns=\"{}\"", escape(ns));
                }
                e.name.clone()
            }
        };
        let _ = write!(out, "<{name}{declared}");
        for a in &e.attrs {
            let of = uri(a.ns);
            let mut prefix = None;
            if a.ns == Namespace::Xmlns {
                let odd = match &a.prefix {
                    None => skip_default,
                    Some(_) => local.get(a.name.as_str()) != Some(&a.value.as_str()) && prefix_for(&map, &a.value, Some(&a.name)).as_ref() == Some(&a.name),
                };
                if a.value == XML || odd {
                    continue;
                }
                prefix = a.prefix.as_ref().map(|_| "xmlns".to_string());
            } else if a.ns != Namespace::Null && !of.is_empty() {
                prefix = prefix_for(&map, of, a.prefix.as_deref());
                if prefix.is_none() {
                    let free = a.prefix.as_deref().filter(|&p| of != XMLNS && !map.iter().any(|(u, l)| u != of && l.iter().any(|q| q == p)));
                    let p = match free {
                        Some(p) => {
                            map.entry(of.to_string()).or_default().push(p.to_string());
                            p.to_string()
                        }
                        None => fresh(&mut map, of),
                    };
                    let _ = write!(out, " xmlns:{p}=\"{}\"", escape(of));
                    prefix = Some(p);
                }
            }
            out.push(' ');
            if let Some(p) = prefix {
                out.push_str(&p);
                out.push(':');
            }
            let _ = write!(out, "{}=\"{}\"", a.name, escape(&a.value));
        }
        let content = e.template.unwrap_or(id);
        if self.children(content).is_empty() {
            let void = matches!(
                e.name.as_str(),
                "area" | "base" | "basefont" | "bgsound" | "br" | "col" | "embed" | "frame" | "hr" | "img" | "input" | "keygen" | "link" | "meta" | "param"
                    | "source" | "track" | "wbr"
            );
            return match (e.ns == Namespace::Html, void) {
                (true, true) => out.push_str(" />"),
                (true, false) => {
                    let _ = write!(out, "></{name}>");
                }
                _ => out.push_str("/>"),
            };
        }
        out.push('>');
        self.children(content).iter().for_each(|&c| self.write_xml(c, inner, &map, next, out));
        let _ = write!(out, "</{name}>");
    }
}
