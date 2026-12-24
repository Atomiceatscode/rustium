//! HTML parsing (HTML Standard §13.2).

mod entities;
mod foreign;
mod quirks;
pub mod sieve;
pub mod select;
pub mod tokenizer;
mod tree_builder;
pub mod xml;

use rustium_dom::{Attribute, Document, Namespace, NodeId};
pub use tree_builder::{Options, Step, TreeBuilder};

/// Parses a complete document. `scripting` controls how `noscript` is parsed.
pub fn parse(input: &str, scripting: bool) -> Document {
    TreeBuilder::new(input, &Options { scripting, shadow_roots: true }).parse_document()
}

/// Text without tags, with its character references replaced.
pub fn decode_references(s: &str) -> String {
    let mut t = tokenizer::Tokenizer::new(s);
    let mut out = String::new();
    loop {
        match t.next_token() {
            tokenizer::Token::Eof => return out,
            tokenizer::Token::Char(c) => out.push(c),
            _ => {}
        }
    }
}

/// Parses a fragment as if it were the `innerHTML` of the given context element.
/// The parsed nodes are the children of the returned node.
pub fn parse_fragment(
    input: &str,
    scripting: bool,
    ns: Namespace,
    context: &str,
    attrs: Vec<Attribute>,
    shadow_roots: bool,
) -> (Document, NodeId) {
    TreeBuilder::new(input, &Options { scripting, shadow_roots }).parse_fragment(ns, context, attrs)
}
