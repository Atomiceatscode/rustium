//! What makes styling many elements quick: small hashes, a filter that knows
//! which selectors cannot match, and variables that share what they inherit.

use crate::selector::{Combinator, Selector, Simple};
use crate::tokenizer::Token;
use rustium_dom::{name_hash as hash, Document, Element, NodeId, ATTRIBUTE, CLASS, ID, LINK, ROOT, TYPE};
use std::cell::RefCell;
use rustium_dom::quick::{HashSet, Quick};
use std::hash::Hasher;

use std::rc::{Rc, Weak};

pub use rustium_dom::quick::HashMap as QuickMap;

/// The hashes of all that selectors can find an element by.
pub(crate) struct Names<'a> {
    own: &'a [u32],
    /// The root, and classes that an animation shows.
    more: Vec<u32>,
}

impl Names<'_> {
    pub fn of<'a>(doc: &Document, n: NodeId, e: &'a Element) -> Names<'a> {
        let mut more = Vec::new();
        if let Some(v) = e.shown_value("class") {
            more.extend(v.split_ascii_whitespace().map(|c| hash(CLASS, c)));
        }
        if doc.document_element() == Some(n) {
            more.push(ROOT);
        }
        Names { own: e.names(), more }
    }
    pub fn all(&self) -> impl Iterator<Item = &u32> {
        let own = self.own.iter().enumerate().filter(|(i, h)| !self.own[..*i].contains(h)).map(|x| x.1);
        own.chain(self.more.iter().filter(|h| !self.own.contains(h)))
    }
    pub fn has(&self, h: u32) -> bool {
        self.own.contains(&h) || self.more.contains(&h)
    }
}

/// The names that an element must have to match a compound selector. Nothing if
/// it is one alone, by which rules are found anyway.
pub(crate) fn needs(simples: &[Simple]) -> Box<[u32]> {
    let mut l: Vec<u32> = keys(simples).filter(|k| k.0 > 0).map(|k| k.1).collect();
    l.dedup();
    if l.len() < 2 && best(simples).0 > TYPE {
        l.clear();
    }
    l.into()
}

/// A rule that may match, with what can be said without looking at it.
#[derive(Clone, Copy)]
pub(crate) struct Candidate {
    pub rule: u32,
    /// Names that the element and something above it must have, or 0.
    need: u32,
    above: u32,
}

impl Candidate {
    /// `found` is the name that the rule is known by.
    pub fn new(rule: u32, s: &Selector, found: u32) -> Candidate {
        let need = needs(s.subject()).iter().copied().find(|&h| h != found).unwrap_or(0);
        Candidate { rule, need, above: above(s).first().copied().unwrap_or(0) }
    }
    pub fn may_fit(&self, names: &Names, up: Option<&Ancestors>) -> bool {
        (self.need == 0 || names.has(self.need)) && (self.above == 0 || up.is_none_or(|u| u.may_have(&[self.above])))
    }
}

/// The names in a compound selector, with how telling they are.
fn keys(simples: &[Simple]) -> impl Iterator<Item = (u8, u32)> + '_ {
    simples.iter().map(|s| match s {
        Simple::Id(k) => (ID, hash(ID, k)),
        Simple::Class(k) => (CLASS, k.hash),
        Simple::Attr { name, .. } => (ATTRIBUTE, hash(ATTRIBUTE, name)),
        Simple::Type(k) => (TYPE, hash(TYPE, k)),
        Simple::Root => (ID, ROOT),
        Simple::Link | Simple::AnyLink | Simple::Visited => (ATTRIBUTE, LINK),
        _ => (0, 0),
    })
}

/// The most telling name in a compound selector, with how telling it is.
fn best(simples: &[Simple]) -> (u8, u32) {
    keys(simples)
        .max_by_key(|k| k.0)
        .unwrap_or((0, 0))
}

/// Names of which an element has at least one if the selector matches it.
pub(crate) fn subject_keys(s: &[Simple]) -> Option<Vec<u32>> {
    let own = best(s);
    if own.0 > TYPE {
        return Some(vec![own.1]);
    }
    let lists = s.iter().filter_map(|s| match s {
        Simple::Is(l) | Simple::Where(l) => l
            .iter()
            .map(|s| subject_keys(s.subject()))
            .collect::<Option<Vec<_>>>(),
        _ => None,
    });
    let lists = lists.map(|l| {
        let mut l: Vec<u32> = l.into_iter().flatten().collect();
        l.sort_unstable();
        l.dedup();
        l
    });
    lists
        .min_by_key(Vec::len)
        .or_else(|| (own.0 > 0).then(|| vec![own.1]))
}

/// Names that must be found above an element for a selector to match it.
pub(crate) fn above(s: &Selector) -> Box<[u32]> {
    let mut out = Vec::new();
    for w in s.compounds.windows(2) {
        match w[0].1 {
            Combinator::Child | Combinator::Descendant => {
                let k = best(&w[1].0);
                if k.0 == CLASS {
                    out.extend(keys(&w[1].0).filter(|k| k.0 >= CLASS).map(|k| k.1));
                } else if k.0 > 0 {
                    out.push(k.1);
                }
            }
            Combinator::NextSibling | Combinator::LaterSibling => {}
            // What comes now is in another tree.
            Combinator::Slot | Combinator::Part => break,
        }
    }
    out.truncate(6);
    out.into()
}

/// The most telling names of the compound selectors around the subject, with
/// how each is reached from the one before. 0 where nothing is known.
pub(crate) fn chain(s: &Selector) -> Box<[(u32, Combinator)]> {
    let l: Vec<_> = s.compounds.windows(2).map(|w| (best(&w[1].0).1, w[0].1)).collect();
    l.into()
}

/// A set of names that can be wrong only by having more.
#[derive(Clone)]
struct Filter([u64; 64]);

impl Filter {
    fn add(&mut self, h: u32) {
        self.0[(h >> 6 & 63) as usize] |= 1 << (h & 63);
    }
    fn has(&self, h: u32) -> bool {
        self.0[(h >> 6 & 63) as usize] & 1 << (h & 63) != 0
    }
}

/// The names of the elements above the one that is being styled.
#[derive(Default)]
pub(crate) struct Ancestors(Vec<(NodeId, Filter, Vec<u32>)>);

impl Ancestors {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    /// Gets ready for an element.
    pub fn enter(&mut self, doc: &Document, n: NodeId) {
        let Some(p) = doc.parent(n) else {
            return self.0.clear();
        };
        while self.0.last().is_some_and(|l| l.0 != p) {
            self.0.pop();
        }
        if !self.0.is_empty() {
            return;
        }
        let mut chain: Vec<NodeId> = std::iter::successors(Some(p), |&p| doc.parent(p)).collect();
        chain.reverse();
        for p in chain {
            self.push(doc, p);
        }
    }
    fn push(&mut self, doc: &Document, n: NodeId) {
        let mut f = self.0.last().map_or(Filter([0; 64]), |l| l.1.clone());
        let mut own = Vec::new();
        match doc.element(n) {
            Some(e) => {
                own.extend(Names::of(doc, n, e).all());
                own.iter().for_each(|&h| f.add(h));
            }
            // Nothing is known about what is around a shadow tree.
            None if doc.shadow(n).is_some() => {
                f = Filter([!0; 64]);
                own.push(0);
            }
            None => {}
        }
        self.0.push((n, f, own));
    }
    /// The elements in `n` come next.
    pub fn descend(&mut self, doc: &Document, n: NodeId) {
        if doc.parent(n) == self.0.last().map(|l| l.0) {
            self.push(doc, n);
        }
    }
    /// Whether elements with these names are above as a selector wants them, as
    /// far as that is known.
    pub fn may_fit(&self, chain: &[(u32, Combinator)]) -> bool {
        fn rest(l: &[(NodeId, Filter, Vec<u32>)], chain: &[(u32, Combinator)]) -> bool {
            let Some((&(h, how), more)) = chain.split_first() else { return true };
            let has = |own: &[u32]| h == 0 || own.contains(&h);
            match how {
                // Siblings have the same elements above them.
                Combinator::NextSibling | Combinator::LaterSibling => rest(l, more),
                Combinator::Slot | Combinator::Part => true,
                Combinator::Child => l.split_last().is_some_and(|(p, up)| p.2.first() == Some(&0) || has(&p.2) && rest(up, more)),
                Combinator::Descendant => {
                    let mut l = l;
                    while let Some((p, up)) = l.split_last() {
                        if p.2.first() == Some(&0) || has(&p.2) && rest(up, more) {
                            return true;
                        }
                        l = up;
                    }
                    false
                }
            }
        }
        chain.is_empty() || self.0.is_empty() || rest(&self.0, chain)
    }
    pub fn may_have(&self, names: &[u32]) -> bool {
        self.0
            .last()
            .is_none_or(|l| names.iter().all(|&h| l.1.has(h)))
    }
}

type Value = Rc<[Token]>;

/// Custom properties. Those of the parent are not copied.
#[derive(Clone, Debug, Default)]
pub struct Vars {
    own: QuickMap<Rc<str>, Option<Value>>,
    parent: Option<Rc<Vars>>,
    depth: u8,
    /// Stands for all that is in it, once somebody has asked.
    digest: std::cell::OnceCell<u128>,
}

impl Vars {
    pub fn get(&self, name: &str) -> Option<&Value> {
        let mut at = Some(self);
        while let Some(v) = at {
            if let Some(x) = v.own.get(name) {
                return x.as_ref();
            }
            at = v.parent.as_deref();
        }
        None
    }
    /// The names of those that have a value, sorted.
    pub fn names(&self) -> Vec<Rc<str>> {
        let mut all: Vec<Rc<str>> = std::iter::successors(Some(self), |v| v.parent.as_deref()).flat_map(|v| v.own.keys().cloned()).collect();
        all.sort();
        all.dedup();
        all.retain(|n| n.starts_with("--") && self.get(n).is_some());
        all
    }
    /// Those of `parent` with some that are different or gone. The same
    /// changes give the same object as long as it is in use, so that styles
    /// can be compared quickly.
    pub fn with(
        parent: &Rc<Vars>,
        own: impl IntoIterator<Item = (Rc<str>, Option<Value>)>,
    ) -> Rc<Vars> {
        type Known = QuickMap<u64, Vec<Weak<Vars>>>;
        thread_local!(static KNOWN: RefCell<(Known, usize)> = RefCell::default());
        let own: QuickMap<_, _> = own
            .into_iter()
            .filter(|(k, v)| parent.get(k) != v.as_ref())
            .collect();
        if own.is_empty() {
            return parent.clone();
        }
        let v = Vars::join(parent, own);
        let hash = v.own.iter().fold(
            v.parent.as_ref().map_or(0, |p| Rc::as_ptr(p) as u64),
            |h, (k, x)| {
                let mut q = Quick::default();
                q.write(k.as_bytes());
                // A few tokens are looked at, or all values that scripts give
                // to one variable end up in one list.
                q.write_usize(x.as_ref().map_or(0, |x| x.len() + 1));
                for t in x.iter().flat_map(|x| x.iter()).take(8) {
                    match t {
                        Token::Number(value) | Token::Dimension(value, _) | Token::Percentage(value) => q.write_u32(value.to_bits()),
                        Token::Ident(s) | Token::Hash(s, _) | Token::String(s) => q.write(s.as_bytes()),
                        _ => {}
                    }
                }
                h.wrapping_add(q.finish())
            },
        );
        KNOWN.with_borrow_mut(|(known, limit)| {
            let l = known.entry(hash).or_default();
            if let Some(old) = l
                .iter()
                .filter_map(Weak::upgrade)
                .find(|o| o.is_like(&v) == Some(true))
            {
                return old;
            }
            let v = Rc::new(v);
            l.retain(|w| w.strong_count() > 0);
            l.push(Rc::downgrade(&v));
            if known.len() > *limit {
                known.retain(|_, l| l.iter().any(|w| w.strong_count() > 0));
                *limit = known.len() * 2 + 256;
            }
            v
        })
    }
    fn join(parent: &Rc<Vars>, own: QuickMap<Rc<str>, Option<Value>>) -> Vars {
        if parent.own.is_empty() {
            return Vars {
                own,
                parent: None,
                depth: 0,
                digest: Default::default(),
            };
        }
        let small = |v: &Vars| v.own.len() < 32;
        if parent.depth < 6 && !(small(parent) && parent.parent.is_some()) {
            return Vars {
                own,
                parent: Some(parent.clone()),
                depth: parent.depth + 1,
                digest: Default::default(),
            };
        }
        // Joins what is small, or everything if the chain gets too long.
        let mut all = parent.own.clone();
        let mut next = parent.parent.clone();
        while let Some(v) = next
            .clone()
            .filter(|v| parent.depth >= 6 || small(v) && v.parent.is_some())
        {
            for (k, x) in &v.own {
                all.entry(k.clone()).or_insert_with(|| x.clone());
            }
            next = v.parent.clone();
        }
        all.extend(own);
        if next.is_none() {
            all.retain(|_, v| v.is_some());
        }
        Vars {
            own: all,
            depth: next.as_ref().map_or(0, |n| n.depth + 1),
            parent: next,
            digest: Default::default(),
        }
    }
    pub fn keys(&self) -> impl Iterator<Item = Rc<str>> {
        let mut out: HashSet<Rc<str>> = HashSet::default();
        let mut at = Some(self);
        while let Some(v) = at {
            out.extend(v.own.keys().cloned());
            at = v.parent.as_deref();
        }
        out.retain(|k| k.starts_with("--") && self.get(k).is_some());
        out.into_iter()
    }
}

/// A number for a variable, too large for two of them to share by chance.
fn number_of(name: &str, value: &Value) -> u128 {
    use std::hash::{DefaultHasher, Hash};
    struct Both(DefaultHasher, DefaultHasher);
    impl std::fmt::Write for Both {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0.write(s.as_bytes());
            self.1.write(s.as_bytes());
            Ok(())
        }
    }
    let mut h = Both(DefaultHasher::new(), DefaultHasher::new());
    1u8.hash(&mut h.1);
    let _ = std::fmt::Write::write_fmt(&mut h, format_args!("{name}\0{value:?}"));
    (h.0.finish() as u128) << 64 | h.1.finish() as u128
}

impl Vars {
    /// The sum of the numbers of all variables with a value.
    fn digest(&self) -> u128 {
        *self.digest.get_or_init(|| {
            let mut sum = self.parent.as_ref().map_or(0, |p| p.digest());
            for (k, v) in self.own.iter().filter(|(k, _)| k.starts_with("--")) {
                if let Some(old) = self.parent.as_ref().and_then(|p| p.get(k)) {
                    sum = sum.wrapping_sub(number_of(k, old));
                }
                if let Some(v) = v {
                    sum = sum.wrapping_add(number_of(k, v));
                }
            }
            sum
        })
    }
    /// Compares what is different from the parent if the parent is the same.
    fn is_like(&self, o: &Vars) -> Option<bool> {
        let same = match (&self.parent, &o.parent) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same.then(|| self.own == o.own)
    }
}

impl PartialEq for Vars {
    fn eq(&self, o: &Vars) -> bool {
        if let Some(b) = self.is_like(o) {
            return b;
        }
        self.digest() == o.digest()
    }
}
// Lets references to the same object count as equal without a look at it.
impl Eq for Vars {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables() {
        let v = |s: &str| Some(Rc::from([Token::Ident(s.into())]));
        let mut at = Vars::with(
            &Rc::default(),
            (0..50).map(|i| (Rc::from(format!("--{i}")), v("x"))),
        );
        let first = at.clone();
        for i in 0..40 {
            at = Vars::with(
                &at,
                [
                    (Rc::from(format!("--{i}")), None),
                    (Rc::from("--a"), v(&i.to_string())),
                ],
            );
        }
        assert_eq!(
            (at.get("--a"), at.get("--39"), at.get("--40")),
            (v("39").as_ref(), None, v("x").as_ref())
        );
        assert_eq!(at.keys().count(), 11);
        let same = Vars::with(
            &first,
            (0..40)
                .map(|i| (Rc::from(format!("--{i}")), None))
                .chain([(Rc::from("--a"), v("39"))]),
        );
        assert!(same == at && same != first);
        let again = Vars::with(&first, [(Rc::from("--1"), v("y"))]);
        assert!(Rc::ptr_eq(
            &again,
            &Vars::with(&first, [(Rc::from("--1"), v("y"))])
        ));
    }
}
