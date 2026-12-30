//! A parser for XML 1.0 with namespaces, as `DOMParser` and `XMLHttpRequest`
//! use it.

use rustium_dom::{Attribute, Document, Namespace, NodeData, NodeId};
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;

/// Parses a complete document. The error names the place and the problem.
pub fn parse(input: &str) -> Result<Document, String> {
    match parse_partially(input) {
        (d, None) => Ok(d),
        (_, Some(e)) => Err(e),
    }
}

/// Parses what is to go into an element. The namespaces are those that are in
/// scope there, by prefix. The nodes are the children of the returned node.
pub fn parse_fragment(input: &str, scope: HashMap<String, String>) -> Result<(Document, NodeId), String> {
    let text = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut p = Parser::new(&text);
    let root = p.doc.create(NodeData::Fragment);
    p.scopes.push(scope);
    p.open.push((root, String::new()));
    while !p.rest().is_empty() {
        p.item()?;
        if p.open.is_empty() {
            return Err("Extra content at the end of the document".into());
        }
    }
    match p.open.len() {
        1 => Ok((p.doc, root)),
        _ => Err("Premature end of data".into()),
    }
}

/// Parses up to the first error, which it returns too.
pub fn parse_partially(input: &str) -> (Document, Option<String>) {
    let text = input.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut p = Parser::new(text);
    match p.run() {
        Ok(()) => (p.doc, None),
        Err(m) => {
            let before = &text[..p.pos.min(text.len())];
            let line = before.matches('\n').count() + 1;
            let column = before.chars().rev().take_while(|&c| c != '\n').count() + 1;
            (p.doc, Some(format!("error on line {line} at column {column}: {m}")))
        }
    }
}

/// Puts a parsed document into another bit by bit, so that scripts can run in
/// between.
pub struct Feed {
    from: Document,
    /// Open nodes with their copies and the number of children copied.
    open: Vec<(NodeId, NodeId, usize)>,
    /// The names of custom elements that scripts have defined.
    pub custom: Rc<HashSet<String>>,
}

impl Feed {
    pub fn new(from: Document) -> Feed {
        Feed { from, open: Vec::new(), custom: Rc::default() }
    }
    /// Goes on with another element in the place of an open one.
    pub fn replace(&mut self, old: NodeId, new: NodeId) {
        for o in self.open.iter_mut().filter(|o| o.1 == old) {
            o.1 = new;
        }
    }
    pub fn resume(&mut self, doc: &mut Document) -> crate::Step {
        if self.open.is_empty() {
            self.open.push((Document::ROOT, doc.page, 0));
        }
        while let Some(top) = self.open.last_mut() {
            let (from, to) = (top.0, top.1);
            let Some(&c) = self.from.children(from).get(top.2) else {
                self.open.pop();
                if self.from.element(from).is_some_and(|e| e.name == "script" && matches!(e.ns, Namespace::Html | Namespace::Svg)) {
                    return crate::Step::Script(to);
                }
                continue;
            };
            top.2 += 1;
            let n = doc.import_one(&self.from, c);
            doc.append(to, n);
            self.open.push((c, n, 0));
            if !self.custom.is_empty() {
                let named = |e: &&rustium_dom::Element| self.custom.contains(&e.name) || e.is.as_ref().is_some_and(|i| self.custom.contains(&**i));
                if doc.element(n).filter(|e| e.ns == Namespace::Html).filter(named).is_some() {
                    return crate::Step::Custom(n);
                }
            }
        }
        crate::Step::Done
    }
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    doc: Document,
    /// Open elements with the names they were written with.
    open: Vec<(NodeId, String)>,
    /// Namespaces by prefix, for each open element.
    scopes: Vec<HashMap<String, String>>,
    entities: HashMap<String, String>,
    /// The document type allows the names of HTML's characters.
    html_entities: bool,
    /// Attributes that elements get unless they have them.
    defaults: HashMap<String, Vec<Default>>,
    /// How much text entities have added, against ones that grow forever.
    expanded: usize,
}

/// An attribute from the document type.
#[derive(Clone)]
struct Default {
    name: String,
    value: Option<String>,
    /// Spaces around its words do not count.
    words: bool,
}

type Res<T = ()> = Result<T, String>;

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}
fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(c, ':' | '_' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}'
            | '\u{37f}'..='\u{1fff}' | '\u{200c}'..='\u{200d}' | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}'
            | '\u{3001}'..='\u{d7ff}' | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
}
fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || matches!(c, '-' | '.' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}')
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Parser {
            text,
            pos: 0,
            doc: Document::new(),
            open: Vec::new(),
            scopes: vec![HashMap::from_iter([(String::new(), String::new())])],
            entities: HashMap::default(),
            html_entities: false,
            defaults: HashMap::default(),
            expanded: 0,
        }
    }
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }
    fn eat(&mut self, s: &str) -> bool {
        let yes = self.rest().starts_with(s);
        if yes {
            self.pos += s.len();
        }
        yes
    }
    fn expect(&mut self, s: &str) -> Res {
        if self.eat(s) {
            return Ok(());
        }
        Err(format!("expected '{s}'"))
    }
    fn take(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.find(|c| !f(c)).unwrap_or(rest.len());
        self.pos += end;
        &rest[..end]
    }
    fn space(&mut self) -> bool {
        !self.take(is_space).is_empty()
    }
    fn until(&mut self, end: &str, what: &str) -> Res<&'a str> {
        let rest = self.rest();
        let Some(i) = rest.find(end) else { return Err(format!("{what} is not finished")) };
        self.pos += i + end.len();
        Ok(&rest[..i])
    }
    fn name(&mut self) -> Res<&'a str> {
        if !self.rest().starts_with(is_name_start) {
            return Err("expected a name".into());
        }
        Ok(self.take(is_name))
    }
    fn parent(&self) -> NodeId {
        let n = self.open.last().map_or(Document::ROOT, |o| o.0);
        // What is in a template is not among its children.
        self.doc.element(n).and_then(|e| e.template).unwrap_or(n)
    }

    fn run(&mut self) -> Res {
        if self.rest().starts_with("<?xml") && self.rest()[5..].starts_with(is_space) {
            let text = self.until("?>", "The XML declaration")?;
            let version = text.split_once("version").map_or("", |t| t.1).trim_start_matches(|c| is_space(c) || c == '=');
            let version = version.get(1..).and_then(|v| v.split(['"', '\'']).next()).unwrap_or("");
            if !version.strip_prefix("1.").is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())) {
                return Err(format!("Unsupported version '{version}'"));
            }
        }
        while !self.rest().is_empty() {
            self.item()?;
        }
        if let Some((_, name)) = self.open.last() {
            return Err(format!("Premature end of data in tag {name}"));
        }
        if self.doc.document_element().is_none() {
            return Err("Document is empty".into());
        }
        Ok(())
    }

    fn item(&mut self) -> Res {
        if self.eat("<!--") {
            let text = self.until("-->", "Comment")?;
            if text.contains("--") {
                return Err("Double hyphen within comment".into());
            }
            let n = self.doc.create(NodeData::Comment(text.into()));
            self.doc.append(self.parent(), n);
        } else if self.eat("<![CDATA[") {
            if self.open.is_empty() {
                return Err("Start tag expected, '<' not found".into());
            }
            let text = self.until("]]>", "CData section")?;
            let n = self.doc.create(NodeData::Text(text.into()));
            self.doc.cdata.insert(n);
            self.doc.append(self.parent(), n);
        } else if self.eat("<?") {
            let target = self.name()?.to_string();
            if target.eq_ignore_ascii_case("xml") {
                return Err("XML declaration allowed only at the start of the document".into());
            }
            let data = self.until("?>", "Processing instruction")?.trim_start_matches(is_space).to_string();
            let n = self.doc.create(NodeData::ProcessingInstruction { target: target.into(), data });
            self.doc.append(self.parent(), n);
        } else if self.eat("<!DOCTYPE") {
            self.doctype()?;
        } else if self.eat("</") {
            let name = self.name()?;
            match self.open.pop() {
                Some((_, open)) if open == name => {}
                Some((_, open)) => return Err(format!("Opening and ending tag mismatch: {open} and {name}")),
                None => return Err("Extra content at the end of the document".into()),
            }
            self.scopes.pop();
            self.space();
            self.expect(">")?;
        } else if self.eat("<") {
            self.element()?;
        } else {
            let text = self.take(|c| c != '<');
            if !self.open.is_empty() {
                if text.contains("]]>") {
                    return Err("Sequence ']]>' not allowed in content".into());
                }
                let text = self.decode(text, 0)?;
                self.add_text(&text);
            } else if !text.trim_matches(is_space).is_empty() {
                self.pos -= text.trim_start_matches(is_space).len();
                let after = self.doc.document_element().is_some();
                return Err(if after { "Extra content at the end of the document" } else { "Start tag expected, '<' not found" }.into());
            }
        }
        Ok(())
    }

    fn add_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.doc.insert_text(self.parent(), text, None);
        }
    }

    fn element(&mut self) -> Res {
        if self.open.is_empty() && self.doc.document_element().is_some() {
            return Err("Extra content at the end of the document".into());
        }
        let name = self.name()?.to_string();
        let mut raw: Vec<(String, String)> = Vec::new();
        let empty = loop {
            let spaced = self.space();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if !spaced {
                return Err("attributes construct error".into());
            }
            let key = self.name()?.to_string();
            self.space();
            if !self.eat("=") {
                return Err(format!("Specification mandates value for attribute {key}"));
            }
            self.space();
            let quote = if self.eat("\"") { "\"" } else if self.eat("'") { "'" } else { return Err("AttValue: \" or ' expected".into()) };
            let value = self.until(quote, "AttValue")?;
            if value.contains('<') {
                return Err(format!("Unescaped '<' not allowed in attributes values of {key}"));
            }
            let value = self.decode(&value.replace(['\n', '\t'], " "), 0)?;
            if raw.iter().any(|a| a.0 == key) {
                return Err(format!("Attribute {key} redefined"));
            }
            raw.push((key, value));
        };
        for d in self.defaults.get(&name).cloned().unwrap_or_default() {
            let Some(v) = d.value.filter(|_| !raw.iter().any(|a| a.0 == d.name)) else { continue };
            let v = self.decode(&v.replace(['\n', '\t', '\r'], " "), 0)?;
            raw.push((d.name, if d.words { v.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ") } else { v }));
        }
        let mut scope = self.scopes.last().cloned().unwrap_or_default();
        for (k, v) in &raw {
            if k == "xmlns" {
                scope.insert(String::new(), v.clone());
            } else if let Some(p) = k.strip_prefix("xmlns:") {
                if v.is_empty() {
                    return Err(format!("xmlns:{p}: Empty XML namespace is not allowed"));
                }
                scope.insert(p.to_string(), v.clone());
            }
        }
        let (ns, prefix, local) = self.lookup(&scope, &name, true)?;
        let mut attrs = Vec::new();
        for (k, value) in raw {
            let (ns, prefix, local) = if k == "xmlns" {
                (Namespace::Xmlns, None, k)
            } else {
                self.lookup(&scope, &k, false)?
            };
            attrs.push(Attribute { ns, prefix, name: local, value });
        }
        let n = self.doc.create_element(ns, &local, attrs);
        if let Some(e) = self.doc.element_mut(n) {
            e.prefix = prefix;
        }
        self.doc.append(self.parent(), n);
        if !empty {
            self.open.push((n, name));
            self.scopes.push(scope);
        }
        Ok(())
    }

    /// Splits a name and finds its namespace.
    fn lookup(&mut self, scope: &HashMap<String, String>, name: &str, element: bool) -> Res<(Namespace, Option<Rc<str>>, String)> {
        let Some((prefix, local)) = name.split_once(':') else {
            let uri = if element { scope.get("").map_or("", |u| u) } else { "" };
            let ns = if uri.is_empty() { Namespace::Null } else { self.doc.namespace(uri) };
            return Ok((ns, None, name.into()));
        };
        let ns = match prefix {
            "xml" => Namespace::Xml,
            "xmlns" => Namespace::Xmlns,
            _ => match scope.get(prefix).filter(|u| !u.is_empty()) {
                Some(u) => self.doc.namespace(u),
                None => return Err(format!("Namespace prefix {prefix} on {local} is not defined")),
            },
        };
        if prefix.is_empty() || !local.starts_with(is_name_start) || local.contains(':') {
            return Err(format!("Failed to parse QName '{name}'"));
        }
        Ok((ns, Some(prefix.into()), local.into()))
    }

    /// Replaces the references in text.
    fn decode(&mut self, text: &str, depth: u8) -> Res<String> {
        if !text.contains('&') {
            return Ok(text.into());
        }
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find('&') {
            out += &rest[..i];
            rest = &rest[i + 1..];
            let end = rest.find(';').ok_or("EntityRef: expecting ';'")?;
            let name = &rest[..end];
            rest = &rest[end + 1..];
            if let Some(n) = name.strip_prefix('#') {
                let code = match n.strip_prefix('x') {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => n.parse().ok(),
                };
                let c = code.and_then(char::from_u32).filter(|&c| c >= ' ' || is_space(c));
                out.push(c.ok_or("xmlParseCharRef: invalid character number")?);
                continue;
            }
            match name {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    if let Some(v) = self.entities.get(name).cloned() {
                        self.expanded += v.len();
                        if depth > 16 || self.expanded > 1 << 22 {
                            return Err("Detected an entity reference loop".into());
                        }
                        out += &self.decode(&v, depth + 1)?;
                        continue;
                    }
                    let key = format!("{name};");
                    match crate::entities::ENTITIES.binary_search_by(|e| e.0.cmp(&key)) {
                        Ok(i) if self.html_entities => out += crate::entities::ENTITIES[i].1,
                        _ => return Err(format!("Entity '{name}' not defined")),
                    }
                }
            }
        }
        out += rest;
        Ok(out)
    }

    fn quoted(&mut self) -> Res<String> {
        self.space();
        let quote = if self.eat("\"") { "\"" } else { self.expect("'").map(|_| "'")? };
        self.until(quote, "Literal").map(str::to_string)
    }

    fn doctype(&mut self) -> Res {
        self.space();
        let name = self.name()?.to_string();
        self.space();
        let (mut public_id, mut system_id) = (String::new(), String::new());
        if self.eat("PUBLIC") {
            public_id = self.quoted()?;
            system_id = self.quoted()?;
        } else if self.eat("SYSTEM") {
            system_id = self.quoted()?;
        }
        self.html_entities = public_id.starts_with("-//W3C//DTD XHTML");
        self.space();
        if self.eat("[") {
            self.declarations()?;
            self.space();
        }
        self.expect(">")?;
        let n = self.doc.create(NodeData::Doctype(Box::new(rustium_dom::Doctype { name, public_id, system_id })));
        self.doc.append(Document::ROOT, n);
        Ok(())
    }

    /// What follows `<!ATTLIST`.
    fn attributes(&mut self) -> Res {
        self.space();
        let element = self.name()?.to_string();
        loop {
            self.space();
            if self.eat(">") {
                return Ok(());
            }
            let name = self.name()?.to_string();
            self.space();
            let words = !self.eat("CDATA");
            if words {
                self.take(is_name);
                self.space();
                if self.eat("(") {
                    self.until(")", "Enumeration")?;
                }
            }
            self.space();
            let value = if self.eat("#REQUIRED") || self.eat("#IMPLIED") {
                None
            } else {
                self.eat("#FIXED");
                Some(self.quoted()?)
            };
            // The first one counts.
            let list = self.defaults.entry(element.clone()).or_default();
            if !list.iter().any(|d| d.name == name) {
                list.push(Default { name, value, words });
            }
        }
    }

    /// The internal subset, of which only general entities and attributes
    /// matter.
    fn declarations(&mut self) -> Res {
        loop {
            self.space();
            if self.eat("]") {
                return Ok(());
            }
            if self.eat("<!--") {
                self.until("-->", "Comment")?;
            } else if self.eat("<?") {
                self.until("?>", "Processing instruction")?;
            } else if self.eat("<!ENTITY") {
                self.space();
                let parameter = self.eat("%");
                self.space();
                let name = self.name()?.to_string();
                self.space();
                if self.rest().starts_with(['"', '\'']) {
                    let v = numeric(&self.quoted()?);
                    if !parameter {
                        self.entities.entry(name).or_insert(v);
                    }
                }
                self.until(">", "Entity declaration")?;
            } else if self.eat("<!ATTLIST") {
                self.attributes()?;
            } else if self.eat("<!") {
                self.until(">", "Declaration")?;
            } else if self.eat("%") {
                self.until(";", "Reference")?;
            } else {
                return Err("internal error in the document type declaration".into());
            }
        }
    }
}

/// Replaces only references by number, as the values of entities need.
fn numeric(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("&#") {
        out += &rest[..i];
        rest = &rest[i..];
        let Some(end) = rest.find(';') else { break };
        let n = &rest[2..end];
        let code = n.strip_prefix('x').map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok());
        match code.and_then(char::from_u32) {
            Some(c) => out.push(c),
            None => out += &rest[..=end],
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents() {
        let d = parse("<?xml version='1.0'?>\n<!DOCTYPE a [<!ENTITY e \"x&#38;amp;y\">]><a xmlns='u' xmlns:p='v' p:k='1&lt;'><p:b/>&e;<![CDATA[<z>]]><!--c--></a>").unwrap();
        let a = d.document_element().unwrap();
        let e = d.element(a).unwrap();
        assert_eq!(d.namespace_uri(e.ns), Some("u"));
        assert_eq!(e.attrs.iter().map(|a| (a.name.as_str(), a.value.as_str())).last(), Some(("k", "1<")));
        assert_eq!(d.text_content(a), "x&y<z>");
        let b = d.element(d.children(a)[0]).unwrap();
        assert_eq!((d.namespace_uri(b.ns), b.name.as_str()), (Some("v"), "b"));
    }

    #[test]
    fn errors() {
        for bad in ["", "x", "<a>", "<a></b>", "<a/><b/>", "<a b=c/>", "<a b='1' b='2'/>", "<a>&nbsp;</a>", "<p:a/>", "<a b='<'/>"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let m = parse("<a>\n  <b></a>").err().unwrap();
        assert!(m.starts_with("error on line 2 at column"), "{m}");
        let d = parse("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Strict//EN' ''><a>&nbsp;</a>").unwrap();
        assert_eq!(d.text_content(d.document_element().unwrap()), "\u{a0}");
        let d = parse("<!DOCTYPE a [<!ATTLIST a b CDATA '1' c (x | y) #FIXED ' y ' d ID #IMPLIED>]><a b='2'/>").unwrap();
        let a = d.document_element().unwrap();
        assert_eq!((d.attr(a, "b"), d.attr(a, "c"), d.attr(a, "d")), (Some("2"), Some("y"), None));
        let bomb = "<!DOCTYPE a [<!ENTITY a '&b;&b;'><!ENTITY b '&a;&a;'>]><a>&a;</a>";
        assert!(parse(bomb).is_err());
    }
}
