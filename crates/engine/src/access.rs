//! What assistive technology gets to know about a page: roles, names and
//! states of elements (WAI-ARIA, Accessible Name and Description
//! Computation, HTML and SVG Accessibility API Mappings).

use crate::core::Core;
use crate::forms::input_type;
use crate::js::html::{is_blocked, is_focusable, labeled_control};
use rustium_css::selector::PseudoElement;
use rustium_css::style::{ComputedStyle, ContentItem, Display};
use rustium_dom::{Element, Namespace, NodeData, NodeId};
use rustium_dom::quick::HashSet;
use std::rc::Rc;

/// Roles that authors may use.
const ROLES: [&str; 94] = [
    "alert", "alertdialog", "application", "article", "banner", "blockquote", "button", "caption", "cell", "checkbox", "code", "columnheader", "combobox",
    "comment", "complementary", "contentinfo", "definition", "deletion", "dialog", "directory", "document", "emphasis", "feed", "figure", "form", "generic",
    "graphics-document", "graphics-object", "graphics-symbol", "grid", "gridcell", "group", "heading", "image", "img", "insertion", "link", "list", "listbox",
    "listitem", "log", "main", "mark", "marquee", "math", "menu", "menubar", "menuitem", "menuitemcheckbox", "menuitemradio", "meter", "navigation", "none", "note",
    "option", "paragraph", "presentation", "progressbar", "radio", "radiogroup", "region", "row", "rowgroup", "rowheader", "scrollbar", "search", "searchbox",
    "sectionfooter", "sectionheader", "separator", "slider", "spinbutton", "status", "strong", "subscript", "suggestion", "superscript", "switch", "tab", "table",
    "tablist", "tabpanel", "term", "textbox", "time", "timer", "toolbar", "tooltip", "tree", "treegrid", "treeitem", "doc-abstract", "doc-chapter", "doc-toc",
];
/// Those of digital publishing.
const BOOK: [&str; 37] = [
    "doc-acknowledgments", "doc-afterword", "doc-appendix", "doc-backlink", "doc-biblioentry", "doc-bibliography", "doc-biblioref", "doc-colophon", "doc-conclusion",
    "doc-cover", "doc-credit", "doc-credits", "doc-dedication", "doc-endnote", "doc-endnotes", "doc-epigraph", "doc-epilogue", "doc-errata", "doc-example",
    "doc-footnote", "doc-foreword", "doc-glossary", "doc-glossref", "doc-index", "doc-introduction", "doc-noteref", "doc-notice", "doc-pagebreak", "doc-pagefooter",
    "doc-pageheader", "doc-pagelist", "doc-part", "doc-preface", "doc-prologue", "doc-pullquote", "doc-qna", "doc-subtitle",
];
/// Attributes that mean something on any element.
const GLOBAL: [&str; 19] = [
    "aria-atomic", "aria-braillelabel", "aria-brailleroledescription", "aria-busy", "aria-controls", "aria-current", "aria-describedby", "aria-description",
    "aria-details", "aria-dropeffect", "aria-flowto", "aria-grabbed", "aria-hidden", "aria-keyshortcuts", "aria-label", "aria-labelledby", "aria-live", "aria-owns",
    "aria-relevant",
];
/// Roles whose content can be their name.
const FROM_CONTENT: [&str; 23] = [
    "button", "cell", "checkbox", "columnheader", "comment", "gridcell", "heading", "link", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "radio", "row",
    "rowheader", "switch", "tab", "tooltip", "treeitem", "doc-backlink", "doc-biblioref", "doc-glossref", "doc-noteref",
];
/// Roles that nobody can name.
const NAMELESS: [&str; 14] = [
    "caption", "code", "definition", "deletion", "emphasis", "generic", "insertion", "mark", "none", "paragraph", "strong", "subscript", "superscript", "term",
];

/// How deep a computation is in others.
#[derive(Clone, Copy, Default)]
struct How {
    /// It is for something that refers to this element.
    referred: bool,
    /// It is a part of the content of something.
    within: bool,
    /// What it is in was hidden already.
    hidden: bool,
}

pub(crate) struct Access<'a> {
    core: &'a Core,
}

impl<'a> Access<'a> {
    /// Styles have to be up to date.
    pub fn new(core: &'a Core) -> Access<'a> {
        Access { core }
    }
    fn element(&self, n: NodeId) -> Option<&'a Element> {
        self.core.doc.element(n)
    }
    fn is(&self, n: NodeId, name: &str) -> bool {
        self.core.doc.is_html(n, name)
    }
    /// An attribute, or what a custom element has said in its place.
    fn attr(&self, n: NodeId, name: &str) -> Option<&'a str> {
        self.core.doc.attr(n, name).or_else(|| self.core.innate.get(&(n, name.to_string())).map(String::as_str))
    }
    fn is_true(&self, n: NodeId, name: &str) -> bool {
        self.attr(n, name).is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    }
    fn display(&self, n: NodeId) -> Option<Display> {
        self.core.styles.computed(n).map(|s| s.display)
    }
    fn above(&self, n: NodeId) -> impl Iterator<Item = NodeId> + 'a {
        let doc = &self.core.doc;
        std::iter::successors(doc.flat_parent(n), |&n| doc.flat_parent(n))
    }

    /// Whether an element itself says that it is not there.
    fn hides(&self, n: NodeId) -> bool {
        if self.is(n, "area") {
            return false;
        }
        let Some(s) = self.core.styles.computed(n) else { return true };
        s.display == Display::None || self.is_true(n, "aria-hidden")
    }
    /// Whether an element cannot be seen itself; what is in it may be.
    fn is_unseen(&self, n: NodeId) -> bool {
        self.core.styles.computed(n).is_some_and(|s| !s.text.visible && s.display != Display::Contents)
    }
    /// Whether nobody hears of an element.
    fn is_hidden(&self, n: NodeId) -> bool {
        self.hides(n) || self.is_unseen(n) || self.above(n).any(|a| self.element(a).is_some() && (self.display(a) == Some(Display::None) || self.is_true(a, "aria-hidden") || self.core.skips(a))) || is_blocked(self.core, n)
    }

    // ---- roles -------------------------------------------------------------

    pub fn role(&self, n: NodeId) -> String {
        let own = self.asked_role(n);
        let role = own.unwrap_or_else(|| self.native_role(n));
        match role {
            "img" => "image",
            "directory" => "list",
            "presentation" => "none",
            r => r,
        }
        .to_string()
    }
    /// The first role of the attribute that can be used.
    fn asked_role(&self, n: NodeId) -> Option<&'static str> {
        let text = self.attr(n, "role")?.to_ascii_lowercase();
        for t in text.split_ascii_whitespace() {
            let Some(role) = ROLES.iter().chain(&BOOK).find(|r| **r == t) else { continue };
            match *role {
                // Something that can be used or is described stays what it is.
                "none" | "presentation" if is_focusable(self.core, n) || GLOBAL.iter().any(|a| *a != "aria-hidden" && self.attr(n, a).is_some_and(|v| !v.trim().is_empty())) => return None,
                "form" | "region" if !self.is_named(n) => continue,
                r => return Some(r),
            }
        }
        None
    }
    /// Whether the author has given an element a name.
    fn is_named(&self, n: NodeId) -> bool {
        let title = self.attr(n, "title").is_some_and(|t| !t.trim().is_empty());
        title || self.attr(n, "aria-label").is_some_and(|t| !t.trim().is_empty()) || !self.by_reference(n, "aria-labelledby", &mut HashSet::default()).trim().is_empty()
    }
    /// Whether a landmark is only a part of something smaller.
    fn is_within_section(&self, n: NodeId, main: bool) -> bool {
        self.above(n).any(|a| {
            let named = ["article", "aside", "nav", "section"].iter().any(|t| self.is(a, t)) || main && self.is(a, "main");
            named || matches!(self.asked_role(a), Some("article" | "complementary" | "navigation" | "region")) || main && self.asked_role(a) == Some("main")
        })
    }
    /// The nearest element around that is more than a wrapper.
    fn holder(&self, n: NodeId) -> Option<NodeId> {
        self.above(n).find(|&a| self.element(a).is_some() && !matches!(self.role(a).as_str(), "generic" | "none") || self.attr(a, "role").is_some())
    }

    fn native_role(&self, n: NodeId) -> &'static str {
        let Some(e) = self.element(n) else { return "generic" };
        let has = |a: &str| e.attr(a).is_some();
        match e.ns {
            Namespace::Svg => {
                let named = || self.is_named(n) || self.core.doc.children(n).iter().any(|&c| self.element(c).is_some_and(|c| c.ns == Namespace::Svg && c.name == "title") && !self.core.doc.text_content(c).trim().is_empty());
                return match e.name.as_str() {
                    "svg" if named() => "image",
                    "image" => if self.core.doc.children(n).iter().any(|&c| self.element(c).is_some_and(|c| c.name == "title")) && !named() { "none" } else { "image" },
                    "a" if e.attrs.iter().any(|a| a.name == "href") => "link",
                    "g" if named() => "group",
                    _ if named() => "image",
                    _ => "generic",
                };
            }
            Namespace::MathMl => return if e.name == "math" { "math" } else { "generic" },
            Namespace::Html => {}
            _ => return "generic",
        }
        match e.name.as_str() {
            "a" | "area" if has("href") => "link",
            "address" | "details" | "fieldset" | "hgroup" => "group",
            "optgroup" => "group",
            "article" => "article",
            "aside" => if self.is_within_section(n, false) && !self.is_named(n) { "generic" } else { "complementary" },
            "blockquote" => "blockquote",
            "button" => "button",
            "caption" => "caption",
            "code" => "code",
            "datalist" => "listbox",
            "dd" => "definition",
            "del" | "s" => "deletion",
            "dfn" | "dt" => "term",
            "dialog" => "dialog",
            "em" => "emphasis",
            "figure" => "figure",
            "footer" => if self.is_within_section(n, true) { "sectionfooter" } else { "contentinfo" },
            "form" => if self.is_named(n) { "form" } else { "generic" },
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
            "header" => if self.is_within_section(n, true) { "sectionheader" } else { "banner" },
            "hr" => "separator",
            "html" => "document",
            "img" => {
                // An empty `alt` says that it is only for show.
                if e.attr("alt").is_some_and(|a| a.trim().is_empty()) && !self.is_named_by_aria(n) { "none" } else { "image" }
            }
            "input" => match input_type(&self.core.doc, n).as_str() {
                "button" | "image" | "reset" | "submit" | "file" | "color" => "button",
                "checkbox" => if has("switch") { "switch" } else { "checkbox" },
                "email" | "tel" | "text" | "url" | "password" => if self.has_list(n) { "combobox" } else { "textbox" },
                "search" => if self.has_list(n) { "combobox" } else { "searchbox" },
                "number" => "spinbutton",
                "radio" => "radio",
                "range" => "slider",
                "hidden" => "none",
                "date" | "datetime-local" | "month" | "time" | "week" => "group",
                _ => "textbox",
            },
            "ins" => "insertion",
            "li" => match self.holder(n) {
                Some(p) if self.role(p) == "list" => "listitem",
                _ => if self.owner(n).is_some_and(|p| self.role(p) == "list") { "listitem" } else { "generic" },
            },
            "main" => "main",
            "mark" => "mark",
            "math" => "math",
            "menu" | "ol" | "ul" | "dir" => "list",
            "meter" => "meter",
            "nav" => "navigation",
            "option" => "option",
            "output" => "status",
            "p" => "paragraph",
            "progress" => "progressbar",
            "search" => "search",
            "section" => if self.is_named(n) { "region" } else { "generic" },
            "select" => if self.core.doc.is_list_box(n) { "listbox" } else { "combobox" },
            "strong" => "strong",
            "sub" => "subscript",
            "sup" => "superscript",
            "textarea" => "textbox",
            "time" => "time",
            "table" => "table",
            "tbody" | "thead" | "tfoot" => if self.is_in_table(n) { "rowgroup" } else { "generic" },
            "tr" => if self.is_in_table(n) { "row" } else { "generic" },
            "td" => match self.table(n).map(|t| self.role(t)).as_deref() {
                Some("table") => "cell",
                Some("grid" | "treegrid") => "gridcell",
                _ => "generic",
            },
            "th" => if self.is_in_table(n) { self.header_role(n) } else { "generic" },
            _ => "generic",
        }
    }
    fn has_list(&self, n: NodeId) -> bool {
        self.element(n).and_then(|e| e.attr("list")).and_then(|id| self.core.doc.by_id(self.core.doc.root(n), id)).is_some_and(|l| self.is(l, "datalist"))
    }
    fn is_named_by_aria(&self, n: NodeId) -> bool {
        self.attr(n, "aria-label").is_some_and(|t| !t.trim().is_empty()) || !self.by_reference(n, "aria-labelledby", &mut HashSet::default()).trim().is_empty()
    }
    fn table(&self, n: NodeId) -> Option<NodeId> {
        self.above(n).find(|&a| self.is(a, "table"))
    }
    fn is_in_table(&self, n: NodeId) -> bool {
        self.table(n).is_some_and(|t| matches!(self.role(t).as_str(), "table" | "grid" | "treegrid"))
    }
    fn header_role(&self, n: NodeId) -> &'static str {
        match self.attr(n, "scope").unwrap_or("").to_ascii_lowercase().as_str() {
            "row" | "rowgroup" => return "rowheader",
            "col" | "colgroup" => return "columnheader",
            _ => {}
        }
        let doc = &self.core.doc;
        let Some(row) = doc.parent(n) else { return "columnheader" };
        if doc.parent(row).is_some_and(|p| self.is(p, "thead")) {
            return "columnheader";
        }
        if doc.children(row).iter().any(|&c| self.is(c, "td")) { "rowheader" } else { "columnheader" }
    }
    /// The element that takes this one in with `aria-owns`.
    fn owner(&self, n: NodeId) -> Option<NodeId> {
        let id = self.core.doc.attr(n, "id")?;
        let names = |a: &NodeId| self.core.doc.attr(*a, "aria-owns").is_some_and(|l| l.split_ascii_whitespace().any(|i| i == id)) && !self.is_hidden(*a);
        self.core.doc.descendants(self.core.doc.root(n)).find(names)
    }

    // ---- names -------------------------------------------------------------

    pub fn name(&self, n: NodeId) -> String {
        if self.element(n).is_none() || NAMELESS.contains(&self.role(n).as_str()) && self.attr(n, "role").is_some_and(|r| !r.trim().is_empty()) && !self.is_named(n) {
            return String::new();
        }
        clean(&self.text(n, How::default(), &mut HashSet::default()))
    }
    pub fn description(&self, n: NodeId) -> String {
        let by = self.by_reference(n, "aria-describedby", &mut HashSet::default());
        let own = || self.attr(n, "aria-description").unwrap_or("").to_string();
        clean(&if by.trim().is_empty() { own() } else { by })
    }

    /// The elements that an attribute refers to.
    fn references(&self, n: NodeId, name: &str) -> Vec<NodeId> {
        let doc = &self.core.doc;
        if let Some(l) = self.core.references.get(&(n, name.to_string())) {
            return l.iter().filter_map(|&m| doc.aim(m)).collect();
        }
        let own = doc.attr(n, name);
        if let Some(l) = self.core.references.get(&(n, format!("innate {name}"))).filter(|_| own.is_none()) {
            return l.iter().filter_map(|&m| doc.aim(m)).collect();
        }
        let root = doc.root(n);
        own.unwrap_or("").split_ascii_whitespace().filter_map(|id| doc.aim(doc.by_id(root, id)?)).collect()
    }
    fn by_reference(&self, n: NodeId, name: &str, seen: &mut HashSet<NodeId>) -> String {
        let how = |m| How { referred: true, within: false, hidden: self.is_hidden(m) };
        let before = seen.clone();
        let mut l = Vec::new();
        for m in self.references(n, name) {
            // Each may repeat what another said, and an element may name itself.
            let mut own = before.clone();
            own.remove(&n);
            l.push(self.text(m, how(m), &mut own));
            seen.extend(own);
        }
        l.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
    }

    /// The text alternative of an element or text.
    fn text(&self, n: NodeId, how: How, seen: &mut HashSet<NodeId>) -> String {
        let doc = &self.core.doc;
        let Some(e) = self.element(n) else {
            return match &doc.node(n).data {
                NodeData::Text(t) => t.to_string(),
                _ => String::new(),
            };
        };
        if !seen.insert(n) {
            return String::new();
        }
        if !how.hidden && if how.within { self.hides(n) } else { !how.referred && self.is_hidden(n) } {
            return String::new();
        }
        if how.within && !how.hidden && self.is_unseen(n) {
            return self.content(n, how, seen);
        }
        if !how.referred && !how.within || how.within && !how.referred {
            let by = self.by_reference(n, "aria-labelledby", seen);
            if !by.trim().is_empty() {
                return by;
            }
        }
        let role = self.role(n);
        // What somebody has chosen counts, not how the control is called.
        if how.within {
            if let Some(v) = self.value(n, &role) {
                return v;
            }
        }
        if let Some(l) = self.attr(n, "aria-label").filter(|l| !l.trim().is_empty() && !self.is(n, "slot")) {
            return l.to_string();
        }
        if !matches!(role.as_str(), "none") || self.core.doc.attr(n, "role").is_none() || self.is_control(n) {
            if let Some(t) = self.host_label(n, e, how, seen) {
                return t;
            }
        }
        let summary = self.is(n, "summary") && self.above(n).next().is_some_and(|p| self.is(p, "details") || self.is(p, "slot"));
        let from_content = FROM_CONTENT.contains(&role.as_str()) || summary;
        if from_content || how.referred || how.within {
            let t = self.content(n, How { within: true, ..how }, seen);
            if !t.trim().is_empty() {
                return t;
            }
            let title = self.tooltip(n, e);
            return if title.is_empty() { t } else { title };
        }
        self.tooltip(n, e)
    }
    fn is_control(&self, n: NodeId) -> bool {
        ["input", "select", "textarea", "button", "meter", "progress", "output"].iter().any(|t| self.is(n, t))
    }
    /// The value of a control inside of a label.
    fn value(&self, n: NodeId, role: &str) -> Option<String> {
        let doc = &self.core.doc;
        let native = |n: NodeId| ["input", "textarea"].iter().any(|t| self.is(n, t));
        match role {
            "textbox" | "searchbox" => Some(if native(n) { doc.control_value(n) } else { self.content(n, How { within: true, ..How::default() }, &mut HashSet::default()) }),
            "combobox" | "listbox" => {
                if self.is(n, "select") {
                    let l: Vec<String> = doc.chosen_options(n).into_iter().map(|o| doc.option_text(o)).collect();
                    return Some(l.join(" "));
                }
                if native(n) {
                    return Some(doc.control_value(n));
                }
                let inside = doc.flat_descendants(n).into_iter().chain(self.references(n, "aria-owns").into_iter().flat_map(|o| doc.flat_descendants(o))).chain(self.references(n, "aria-controls").into_iter().flat_map(|o| doc.flat_descendants(o)));
                let chosen: Vec<NodeId> = inside.filter(|&o| self.element(o).is_some() && self.role(o) == "option" && self.is_true(o, "aria-selected")).collect();
                let l: Vec<String> = chosen.into_iter().map(|o| clean(&self.content(o, How { within: true, ..How::default() }, &mut HashSet::default()))).collect();
                if l.is_empty() && role == "combobox" {
                    let t = self.content(n, How { within: true, ..How::default() }, &mut HashSet::default());
                    return Some(t);
                }
                Some(l.join(" "))
            }
            "slider" | "spinbutton" | "scrollbar" | "meter" | "progressbar" => {
                let own = self.attr(n, "aria-valuetext").or(self.attr(n, "aria-valuenow")).map(str::to_string);
                own.or_else(|| native(n).then(|| doc.control_value(n))).or_else(|| self.element(n)?.attr("value").map(str::to_string))
            }
            _ => None,
        }
    }

    /// What HTML and SVG have for names.
    fn host_label(&self, n: NodeId, e: &Element, how: How, seen: &mut HashSet<NodeId>) -> Option<String> {
        let doc = &self.core.doc;
        let full = |s: &str| Some(s.to_string()).filter(|s| !s.trim().is_empty());
        let part = How { within: true, referred: how.referred, hidden: how.hidden };
        let child = |name: &str| doc.children(n).iter().copied().find(|&c| self.is(c, name) && !self.hides(c));
        if e.ns == Namespace::Svg {
            let title = doc.children(n).iter().copied().find(|&c| self.element(c).is_some_and(|c| c.ns == Namespace::Svg && c.name == "title"));
            return title.and_then(|t| full(&doc.text_content(t))).or_else(|| full(e.attrs.iter().find(|a| a.name == "title" && a.ns == Namespace::XLink)?.value.as_ref()));
        }
        if e.ns != Namespace::Html {
            return None;
        }
        let labels = |seen: &mut HashSet<NodeId>| {
            let l: Vec<NodeId> = doc.around(n).into_iter().filter(|&l| self.is(l, "label") && labeled_control(self.core, l) == Some(n) && !self.is_hidden(l)).collect();
            let l: Vec<String> = l.into_iter().filter(|l| !seen.contains(l)).map(|l| clean(&self.text(l, How { referred: true, within: true, hidden: self.is_hidden(l) }, &mut seen.clone()))).collect();
            full(&l.iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" "))
        };
        match e.name.as_str() {
            "input" => {
                let ty = input_type(doc, n);
                if let Some(l) = labels(seen) {
                    return Some(l);
                }
                match ty.as_str() {
                    "button" | "submit" | "reset" => full(e.attr("value").unwrap_or("")).or_else(|| match ty.as_str() {
                        // What the title says is better than what all say.
                        _ if e.attr("value").is_some() || self.attr(n, "title").is_some_and(|t| !t.trim().is_empty()) => None,
                        "submit" => full("Submit"),
                        "reset" => full("Reset"),
                        _ => None,
                    }),
                    "image" if e.attr("alt").is_some() => e.attr("alt").map(str::to_string),
                    "image" => None.or_else(|| full(e.attr("title").unwrap_or(""))).or_else(|| full("Submit")),
                    _ => None,
                }
            }
            "button" | "select" | "textarea" | "meter" | "progress" | "output" => labels(seen),
            "area" => e.attr("alt").map(str::to_string),
            "img" => e.attr("alt").map(str::to_string).or_else(|| {
                if self.attr(n, "title").is_some_and(|t| !t.trim().is_empty()) {
                    return None;
                }
                // The caption of a figure that holds nothing else.
                let figure = self.above(n).find(|&a| self.is(a, "figure"))?;
                let caption = doc.descendants(figure).find(|&c| self.is(c, "figcaption"))?;
                let more = doc.descendants(figure).any(|c| c != n && !doc.contains(caption, c) && match &doc.node(c).data {
                    NodeData::Text(t) => !t.trim().is_empty(),
                    _ => ["img", "video", "audio", "canvas", "iframe", "table"].iter().any(|t| self.is(c, t)),
                });
                if more { None } else { full(&self.text(caption, part, seen)) }
            }),
            "fieldset" => child("legend").and_then(|c| full(&self.text(c, part, seen))),
            "table" => child("caption").and_then(|c| full(&self.text(c, part, seen))),
            "optgroup" | "option" | "track" => full(e.attr("label").unwrap_or("")),
            "figure" => None,
            _ if crate::js::html::is_face(e) => labels(seen),
            _ => None,
        }
    }
    fn tooltip(&self, n: NodeId, e: &Element) -> String {
        let title = self.attr(n, "title").filter(|t| !t.trim().is_empty());
        let typed = ["input", "textarea"].iter().any(|t| self.is(n, t));
        let hint = || e.attr("placeholder").filter(|_| typed).or(self.attr(n, "aria-placeholder"));
        title.or_else(hint).unwrap_or("").to_string()
    }

    /// The text of what is in an element, and of what styles add to it.
    fn content(&self, n: NodeId, how: How, seen: &mut HashSet<NodeId>) -> String {
        let doc = &self.core.doc;
        let mut out = String::new();
        let add = |out: &mut String, t: &str, apart: bool| {
            if apart && !out.is_empty() {
                out.push(' ');
            }
            out.push_str(t);
            if apart {
                out.push(' ');
            }
        };
        for p in [PseudoElement::Marker, PseudoElement::Before] {
            if let Some((t, apart)) = self.styled(n, p) {
                add(&mut out, &t, apart);
            }
        }
        let heading = self.element(n).is_some_and(|e| e.ns == Namespace::Html) && self.asked_role(n).is_none() && self.role(n) == "heading";
        let kids = doc.flat_children(n);
        for &k in kids.iter() {
            if self.element(k).is_some() && (heading && self.core.doc.heading_level(k).is_some() || self.owner(k).is_some_and(|o| o != n)) {
                continue;
            }
            let own = How { hidden: how.hidden, ..how };
            let inline = self.element(k).is_none() || matches!(self.display(k), None | Some(Display::Inline | Display::Contents | Display::Ruby));
            if self.is(k, "br") {
                out.push(' ');
                continue;
            }
            if self.element(k).is_none() && !how.hidden && self.core.styles.computed(n).is_some_and(|s| !s.text.visible) {
                continue;
            }
            let mut t = self.text(k, own, seen);
            if let (true, Some(s)) = (self.element(k).is_none(), self.core.styles.computed(n)) {
                t = rustium_layout::letters::transform(&t, &out, &s.text);
            }
            add(&mut out, &t, !inline);
        }
        for o in self.references(n, "aria-owns") {
            if !doc.contains(o, n) {
                add(&mut out, &self.text(o, How { hidden: false, ..how }, seen), true);
            }
        }
        if let Some((t, apart)) = self.styled(n, PseudoElement::After) {
            add(&mut out, &t, apart);
        }
        out
    }
    /// The text of a pseudo-element, and whether it is a block.
    fn styled(&self, n: NodeId, p: PseudoElement) -> Option<(String, bool)> {
        let s = self.core.styles.pseudo(n, p)?;
        if s.display == Display::None || !s.text.visible {
            return None;
        }
        let items = s.content_alt.as_ref().or(s.content.as_ref())?;
        let mut t = String::new();
        for i in items.iter() {
            match i {
                ContentItem::Text(x) => t.push_str(x),
                ContentItem::Counter { .. } => t.push_str(&&self.counted(n, p, i)),
                ContentItem::OpenQuote | ContentItem::CloseQuote => t.push('"'),
                _ => {}
            }
        }
        // A number that is only told would run into the text after it.
        let told = s.content_alt.is_some() && items.iter().any(|i| matches!(i, ContentItem::Counter { .. }));
        Some((t, told || !matches!(s.display, Display::Inline | Display::Contents)))
    }

    /// A counter, as it is after all that comes before.
    fn counted(&self, n: NodeId, which: PseudoElement, item: &ContentItem) -> String {
        let ContentItem::Counter { name, style, .. } = item else { return String::new() };
        let mut value = 0;
        let mut step = |s: &ComputedStyle| {
            let of = |l: &[(Rc<str>, i32)]| l.iter().rev().find(|c| c.0 == *name).map(|c| c.1);
            value = of(&s.counter_reset).unwrap_or(value) + of(&s.counter_increment).unwrap_or(0);
            value = of(&s.counter_set).unwrap_or(value);
        };
        for m in self.core.doc.flat_descendants(self.core.doc.root(n)) {
            if let Some(s) = self.core.styles.computed(m).filter(|s| s.display != Display::None) {
                step(s);
            }
            for p in [PseudoElement::Before, PseudoElement::After] {
                if let Some(s) = self.core.styles.pseudo(m, p) {
                    step(s);
                }
                if m == n && p == which {
                    return self.core.styles.counters.counter(style, value).to_string();
                }
            }
        }
        String::new()
    }

    // ---- everything ----------------------------------------------------------

    /// What a test asks about an element, as JSON.
    pub fn describe(&self, n: NodeId) -> String {
        let quoted = |s: &str| json(s);
        let mut out = format!("{{\"role\":{},\"label\":{},\"accessibilityId\":\"{}\"", quoted(&self.role(n)), quoted(&self.name(n)), n.0);
        if let Some(p) = self.above(n).find(|&a| self.element(a).is_some() && !matches!(self.role(a).as_str(), "generic" | "none")) {
            out.push_str(&format!(",\"parent\":\"{}\"", self.owner(n).unwrap_or(p).0));
        }
        let more = self.description(n);
        if !more.is_empty() {
            out.push_str(&format!(",\"description\":{}", quoted(&more)));
        }
        for (key, name) in [("checked", "aria-checked"), ("pressed", "aria-pressed")] {
            if let Some(v) = self.state(n, name) {
                out.push_str(&format!(",\"{key}\":{}", quoted(&v)));
            }
        }
        let kids: Vec<String> = self.kids(n).into_iter().map(|k| format!("\"{}\"", k.0)).collect();
        out.push_str(&format!(",\"children\":[{}]}}", kids.join(",")));
        out
    }
    /// Whether something is ticked, pressed and so on.
    fn state(&self, n: NodeId, name: &str) -> Option<String> {
        let role = self.role(n);
        let own = self.attr(n, name).map(|v| v.trim().to_ascii_lowercase()).filter(|v| matches!(v.as_str(), "true" | "false" | "mixed"));
        if name == "aria-pressed" {
            return own.filter(|_| role == "button");
        }
        if !matches!(role.as_str(), "checkbox" | "menuitemcheckbox" | "menuitemradio" | "radio" | "switch" | "option" | "treeitem") {
            return None;
        }
        let e = self.element(n)?;
        if e.is_html("input") && matches!(input_type(&self.core.doc, n).as_str(), "checkbox" | "radio") {
            return Some(if e.state.indeterminate && role != "radio" && role != "switch" { "mixed" } else if e.is_checked() { "true" } else { "false" }.into());
        }
        match own.as_deref() {
            Some("mixed") if matches!(role.as_str(), "radio" | "menuitemradio" | "switch") => Some("false".into()),
            Some(v) => Some(v.into()),
            None if matches!(role.as_str(), "option" | "treeitem") => None,
            None => Some("false".into()),
        }
    }
    /// The nearest elements inside that count.
    fn kids(&self, n: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let taken = |k: NodeId| self.owner(k).is_some_and(|o| o != n);
        for &k in self.core.doc.flat_children(n).iter().filter(|&&k| self.element(k).is_some() && !taken(k)) {
            self.kid(k, &mut out);
        }
        for o in self.references(n, "aria-owns") {
            self.kid(o, &mut out);
        }
        out
    }
    fn kid(&self, k: NodeId, out: &mut Vec<NodeId>) {
        if self.is_hidden(k) {
            return;
        }
        if matches!(self.role(k).as_str(), "generic" | "none") { out.extend(self.kids(k)) } else { out.push(k) }
    }
}

fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

/// Text with single spaces.
fn clean(s: &str) -> String {
    s.split([' ', '\t', '\n', '\r', '\x0c']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}
