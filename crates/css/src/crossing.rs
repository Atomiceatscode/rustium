//! `@view-transition` (CSS View Transitions 2, §3): whether going to another
//! document is shown as a transition.

use crate::parser::{trim, Declaration};
use crate::tokenizer::Token;
use std::rc::Rc;

/// An `@view-transition` rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Crossing {
    /// The value of `navigation`, if there is one: whether that is `auto`.
    pub navigation: Option<bool>,
    pub types: Option<Vec<Rc<str>>>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
}

impl Crossing {
    pub fn new(list: &[Declaration], media: &[Rc<[Token]>], layer: &Option<Rc<str>>) -> Crossing {
        let mut out = Crossing { media: media.to_vec(), layer: layer.clone(), ..Default::default() };
        for d in list.iter().filter(|d| !d.important) {
            match (&*d.name, trim(&d.value)) {
                ("navigation", [t]) if t.is_ident("auto") || t.is_ident("none") => out.navigation = Some(t.is_ident("auto")),
                ("types", [t]) if t.is_ident("none") => out.types = Some(Vec::new()),
                ("types", l) if !l.is_empty() => {
                    let word = |t: &Token| match t {
                        Token::Ident(w) if !w.eq_ignore_ascii_case("none") && !w.eq_ignore_ascii_case("default") && !w.starts_with("-ua-") && !crate::cssom::is_wide(&[t.clone()]) => Some(w.clone()),
                        _ => None,
                    };
                    if let Some(l) = l.iter().filter(|t| !matches!(t, Token::Whitespace)).map(word).collect() {
                        out.types = Some(l);
                    }
                }
                _ => {}
            }
        }
        out
    }
}
