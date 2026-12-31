//! Keeps the tree of boxes up to date by making only those anew that something
//! has changed for. All other boxes keep their numbers, so that what is known
//! about them stays right.

use crate::again::{is_same, Derived};
use crate::anchor;
use crate::boxes::*;
use crate::*;
use rustium_dom::by_node::ByNode;
use rustium_dom::NodeData;

const NONE: u32 = u32::MAX;

/// How boxes are linked, besides their children, and which have changed.
#[derive(Default)]
pub(crate) struct Links {
    /// The box that each one is in.
    up: Vec<u32>,
    /// The box of each element that has just one.
    at: ByNode<u32>,
    /// The layout that each box was new in or had other contents than before.
    stale: Vec<u32>,
    pub now: u32,
    /// Boxes that depend on more than what is said about them.
    odd: Vec<BoxId>,
    /// How many boxes are none any more.
    dead: usize,
}

/// Whether boxes are made for elements in ways that are not all told here.
pub(crate) fn is_usual(doc: &Document, styles: &StyleTree) -> bool {
    !doc.has_math && styles.carousels.is_empty() && doc.overlay.is_none() && doc.scopes.is_empty()
}

impl Links {
    pub fn new(tree: &BoxTree, doc: &Document) -> Option<Links> {
        // Framesets and drawings are fitted into the window.
        if !doc.document_element().is_some_and(|r| doc.is_html(r, "html")) || tree.all().any(|b| b.node.is_some_and(|n| doc.is_html(n, "frameset"))) {
            return None;
        }
        let n = tree.all().count();
        let mut l = Links { up: vec![NONE; n], at: ByNode::new(NONE), stale: vec![0; n], now: 1, odd: Vec::new(), dead: 0 };
        for (i, b) in tree.all().enumerate() {
            if b.style.text.rtl || b.style.is_vertical() || b.first_line.is_some() {
                return None;
            }
            for k in b.children.iter().chain(&b.legend) {
                *l.up.get_mut(k.0 as usize)? = i as u32;
            }
            l.found(b, i as u32);
        }
        Some(l)
    }
    fn found(&mut self, b: &BoxNode, i: u32) {
        if b.style.raw("shape-outside").is_some() {
            self.odd.push(BoxId(i));
        }
        if let (Some(n), None, false) = (b.node, b.of, matches!(b.kind, BoxKind::Text(_))) {
            let at = &mut self.at[n.0 as usize];
            // The highest number stands for several.
            *at = if *at == NONE { i } else { NONE - 1 };
        }
    }
    /// The box of an element, or `Err` if there are several.
    pub fn of(&self, n: NodeId) -> Result<Option<BoxId>, ()> {
        match *self.at.get(n.0 as usize) {
            NONE => Ok(None),
            i if i == NONE - 1 => Err(()),
            i => Ok(Some(BoxId(i))),
        }
    }
    pub fn is_stale(&self, id: BoxId) -> bool {
        self.stale.get(id.0 as usize).is_none_or(|&s| s == self.now)
    }
    /// The contents of a box are not what they were, so neither are those of
    /// all boxes around it.
    pub fn touch(&mut self, tree: &BoxTree, id: BoxId, out: &mut Vec<BoxId>) {
        let mut at = id.0;
        while let Some(s) = self.stale.get_mut(at as usize).filter(|s| **s != self.now) {
            *s = self.now;
            tree.get(BoxId(at)).unmeasure();
            out.push(BoxId(at));
            at = self.up[at as usize];
        }
    }
}

/// Says why boxes can't be kept, if somebody wants to know.
fn no(what: impl Fn() -> String) {
    if crate::again::WHY.with(|w| *w) {
        eprintln!("rustium: all boxes: {}", what());
    }
}

/// What the boxes around one know about it.
fn role(b: &BoxNode) -> (Display, bool, bool, i32) {
    (b.style.display, b.style.is_floating(), b.style.is_out_of_flow(), b.style.order)
}

fn is_able(b: &BoxNode) -> bool {
    b.tight && b.split.is_none() && b.of.is_none() && is_made_alone(b)
}
fn is_made_alone(b: &BoxNode) -> bool {
    use Display::*;
    matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer | BoxKind::Flex | BoxKind::Grid)
        && matches!(b.style.display, Block | InlineBlock | ListItem | FlowRoot | Flex | InlineFlex | Grid | InlineGrid)
}

/// Which boxes stay when those around them are made anew.
pub(crate) struct Reuse<'a> {
    links: &'a Links,
    /// All that has changed, and what is around it.
    dirty: &'a HashSet<NodeId>,
}
impl Reuse<'_> {
    /// The box of an element that can stay in that of its parent.
    pub fn known(&self, tree: &BoxTree, doc: &Document, styles: &StyleTree, parent: NodeId, n: NodeId) -> Option<BoxId> {
        if self.dirty.contains(&n) {
            return None;
        }
        let id = self.links.of(n).ok()??;
        let b = tree.get(id);
        let up = tree.get(BoxId(*self.links.up.get(id.0 as usize).filter(|&&u| u != NONE)?));
        let is_block = |b: &BoxNode| matches!(b.style.display, Display::Block | Display::ListItem | Display::FlowRoot | Display::Flex | Display::Grid);
        let same = styles.get(n).is_some_and(|s| Rc::ptr_eq(s, &b.style)) && up.node == Some(parent) && up.of.is_none();
        let group = |b: &BoxNode| matches!(b.style.display, Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup);
        // Borders that are shared depend on what is around.
        let in_table = !b.style.text.border_collapse
            && matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer)
            && match b.style.display {
                Display::TableCell => up.style.display == Display::TableRow,
                Display::TableRow => group(up),
                _ => group(b) && matches!(up.style.display, Display::Table | Display::InlineTable),
            };
        let simple = b.item && b.split.is_none() && b.of.is_none() && b.order != 0;
        let usual = simple && (in_table || is_made_alone(b) && is_block(b) && is_block(up)) && !up.is_fieldset && !up.fits_content;
        (same && usual && doc.element(n).is_some_and(|e| e.state.layer == 0)).then_some(id)
    }
}

/// Where to begin with what has changed for some nodes: the innermost elements
/// around them whose boxes can be made on their own. `None` if there is none.
fn places(doc: &Document, styles: &StyleTree, tree: &BoxTree, links: &Links, nodes: &[NodeId]) -> Option<Vec<Vec<NodeId>>> {
    let mut out: Vec<Vec<NodeId>> = Vec::new();
    let mut seen: HashSet<NodeId> = HashSet::default();
    let up = |n: &NodeId| doc.flat_parent(*n).or_else(|| doc.composed_parent(*n));
    for &n in nodes {
        if doc.element(n).is_some_and(|e| e.state.layer != 0) {
            no(|| "something on top".into());
            return None;
        }
        // What is assigned to slots matters to all of them.
        let from = if doc.parent(n) != doc.flat_parent(n) && doc.shadow(doc.parent(n).unwrap_or(n)).is_none() { doc.parent(n) } else { Some(n) };
        let mut way: Vec<NodeId> = std::iter::successors(from, up).collect();
        if way.last() != Some(&doc.page) || matches!(doc.node(n).data, NodeData::Comment(_)) {
            continue;
        }
        if way.len() == 1 {
            no(|| "the document itself".into());
            // The document element could be another one.
            return None;
        }
        if let Some(i) = way.iter().rposition(|&a| doc.is_html(a, "select")) {
            way.drain(..i);
        }
        // The first letter or line may be from something further in.
        let starts = |a: NodeId| [PseudoElement::FirstLetter, PseudoElement::FirstLine].iter().any(|&p| styles.pseudo(a, p).is_some());
        if let Some(i) = way.iter().rposition(|&a| starts(a)) {
            way.drain(..i);
        }
        let mut good = None;
        for (i, &a) in way.iter().enumerate() {
            let Some(e) = doc.element(a) else { continue };
            if e.state.layer != 0 {
                no(|| format!("{:?} has layer {}", e.name, e.state.layer));
                return None;
            }
            if links.of(a).is_err() {
                no(|| format!("several boxes of {:?}", e.name));
            }
            if let Some(b) = links.of(a).ok()? {
                // A fieldset chooses among its legends.
                if is_able(tree.get(b)) && !doc.is_html(a, "legend") {
                    good = Some(i);
                    break;
                }
            }
        }
        if good.is_none() {
            no(|| format!("nothing to begin with around {n:?}, {:?}", doc.element(n).map(|e| &e.name)));
        }
        way.drain(..good?);
        if seen.insert(way[0]) {
            out.push(way);
        }
    }
    // Whether something is on top depends on what is around it.
    let around = |t: NodeId| std::iter::successors(Some(t), up).chain(std::iter::successors(Some(t), |&n| doc.parent(n))).any(|a| seen.contains(&a));
    if doc.top_layer.iter().any(|&t| around(t)) {
        no(|| "around something on top".into());
        return None;
    }
    // What is in others is made with those.
    out.retain(|w| !w[1..].iter().any(|a| seen.contains(a)));
    Some(out)
}

#[allow(clippy::too_many_arguments)]
/// Makes the boxes anew for what has changed, whose styles or contents are in
/// `nodes`. Tells which boxes are stale now, or if this does not work whether
/// the tree is as it was.
pub(crate) fn patch(
    tree: &mut BoxTree,
    links: &mut Links,
    doc: &Document,
    styles: &StyleTree,
    bars: &Scrollbars,
    derived: &mut Derived,
    nodes: &[NodeId],
    changed: &HashSet<&str>,
) -> Result<Vec<BoxId>, bool> {
    let count = tree.all().count();
    if nodes.len() > 64 + count / 4 || links.dead > 1000 + count / 2 {
        return Err(true);
    }
    let mut stale = Vec::new();
    links.now += 1;
    let mut whole = true;
    let ways = places(doc, styles, tree, links, nodes).ok_or(true)?;
    let mut dirty: HashSet<NodeId> = HashSet::default();
    for &n in nodes {
        for up in [Document::flat_parent, Document::composed_parent] {
            let mut at = Some(n);
            while let Some(a) = at.filter(|&a| dirty.insert(a) || a == n) {
                at = up(doc, a);
            }
        }
    }
    for way in ways {
        one(tree, links, doc, styles, bars, derived, &dirty, &way, changed, &mut stale, &mut whole).ok_or(whole)?;
    }
    if !changed.is_empty() {
        let shows = |b: &BoxNode| matches!(&b.kind, BoxKind::Replaced(r) if crate::again::shows(r, changed)) || b.marker.as_ref().is_some_and(|m| m.image.is_some());
        let all: Vec<u32> = tree.all().enumerate().filter(|(_, b)| b.order != 0 && shows(b)).map(|(i, _)| i as u32).collect();
        all.into_iter().for_each(|i| links.touch(tree, BoxId(i), &mut stale));
    }
    links.odd.retain(|&i| tree.get(i).order != 0);
    for i in links.odd.clone() {
        links.touch(tree, i, &mut stale);
    }
    Ok(stale)
}

impl Links {
    /// Which boxes have other scroll bars than before.
    pub fn compare_bars(&mut self, tree: &BoxTree, old: &HashMap<NodeId, [bool; 2]>, new: &HashMap<NodeId, [bool; 2]>, stale: &mut Vec<BoxId>) -> Option<()> {
        let mut all: Vec<NodeId> = new.iter().filter(|(n, b)| old.get(n) != Some(*b)).map(|e| *e.0).collect();
        all.extend(old.keys().filter(|n| !new.contains_key(n)));
        for n in all {
            if let Some(b) = self.of(n).ok()? {
                self.touch(tree, b, stale);
            }
        }
        Some(())
    }
}

/// A box and all in it, but for what is in or among those that stay.
fn all_in(tree: &BoxTree, id: BoxId, stay: impl Fn(BoxId) -> bool) -> Vec<BoxId> {
    let mut all = vec![id];
    let mut at = 0;
    while at < all.len() {
        let b = tree.get(all[at]);
        all.extend(b.children.iter().chain(&b.legend).copied().filter(|&k| !stay(k)));
        at += 1;
    }
    all
}

#[allow(clippy::too_many_arguments)]
fn one(
    tree: &mut BoxTree,
    links: &mut Links,
    doc: &Document,
    styles: &StyleTree,
    bars: &Scrollbars,
    derived: &mut Derived,
    dirty: &HashSet<NodeId>,
    way: &[NodeId],
    changed: &HashSet<&str>,
    stale: &mut Vec<BoxId>,
    whole: &mut bool,
) -> Option<()> {
    let first = tree.all().count();
    let mut found = None;
    // First letters and lines are made of what is further in.
    let starts = |a: NodeId| [PseudoElement::FirstLetter, PseudoElement::FirstLine].iter().any(|&p| styles.pseudo(a, p).is_some());
    // What is in slots changes along with what is in the host.
    let slotted = |n: NodeId| doc.element(n).is_some_and(|e| e.shadow.is_some() || e.name == "slot") || doc.shadow(n).is_some();
    let plain = !way.iter().any(|&a| starts(a)) && !dirty.iter().any(|&n| slotted(n));
    for (i, &n) in way.iter().enumerate() {
        let Some(e) = doc.element(n) else { continue };
        if e.state.layer != 0 {
            return None;
        }
        let Some(old) = links.of(n).ok()? else { continue };
        let up = links.up[old.0 as usize];
        if up == NONE || !is_able(tree.get(old)) || doc.is_html(n, "legend") {
            no(|| format!("cannot begin with {:?}", e.name));
            continue;
        }
        if doc.is_html(n, "body") && doc.quirks == QuirksMode::Quirks {
            return None;
        }
        let reuse = Reuse { links, dirty };
        let new = tree.remake(doc, styles, bars, derived, Some(&reuse).filter(|_| plain), n, way.len() - i - 2);
        if !tree.combined.is_empty() || !tree.initials.is_empty() {
            no(|| "combined or initials".into());
            tree.cut(first);
            return None;
        }
        if let Some(new) = new {
            let (a, b) = (tree.get(new), tree.get(old));
            // The page has these from the body.
            let page = !doc.is_html(n, "body") || a.style.is_contained() == b.style.is_contained();
            if is_able(a) && role(a) == role(b) && page {
                found = Some((old, new));
                break;
            }
        }
        no(|| format!("cannot do {:?} alone, {:?}", e.name, new.map(|i| { let b = tree.get(i); (b.tight, role(b), role(tree.get(old))) })));
        // It has to be done along with what is around it.
        tree.cut(first);
    }
    let (old, new) = found?;
    let odd = |b: &BoxNode| {
        let s = &b.style;
        s.text.rtl
            || s.is_vertical()
            || matches!(s.float, Float::Start | Float::End)
            || matches!(s.clear, Clear::Start | Clear::End)
            || b.first_line.is_some()
            || b.settled
            || s.is_out_of_flow() && anchor::is_anchored(s)
            || s.raw("margin-trim").is_some()
    };
    if tree.all().skip(first).any(odd) {
        no(|| "odd box".into());
        tree.cut(first);
        return None;
    }
    let total = tree.all().count();

    // Boxes that are the same as before stay.
    let kept = std::cell::RefCell::new(HashSet::<BoxId>::default());
    let made = all_in(tree, new, |k| (k.0 as usize) < first && { kept.borrow_mut().insert(k); true });
    let kept = kept.into_inner();
    let before = all_in(tree, old, |k| kept.contains(&k));
    let mut names: HashMap<_, u32> = HashMap::with_capacity_and_hasher(before.len(), Default::default());
    for &i in &before {
        if let Some(k) = crate::again::name(tree.get(i)) {
            names.entry(k).and_modify(|p| *p = NONE).or_insert(i.0);
        }
    }
    // The likely partner of each new box, and the one that stays in its place.
    let mut likely = vec![NONE; total - first];
    let mut same = vec![NONE; total - first];
    let mut used: HashSet<u32> = HashSet::default();
    for &id in made.iter().rev() {
        let b = tree.get(id);
        let i = id.0 as usize - first;
        let was = if id == new {
            old.0
        } else {
            match crate::again::name(b) {
                Some(k) => names.get(&k).copied().unwrap_or(NONE),
                None => {
                    let kid = b.children.first().map_or(NONE, |k| if (k.0 as usize) < first { k.0 } else { likely[k.0 as usize - first] });
                    if kid == NONE { NONE } else { links.up[kid as usize] }
                }
            }
        };
        if was == NONE {
            continue;
        }
        likely[i] = was;
        let o = tree.get(BoxId(was));
        let is = |k: &BoxId, p: &BoxId| if (k.0 as usize) < first { k == p } else { same[k.0 as usize - first] == p.0 };
        let kids = b.children.len() == o.children.len() && b.children.iter().zip(&o.children).all(|(k, p)| is(k, p));
        let legend = match (&b.legend, &o.legend) {
            (None, None) => true,
            (Some(k), Some(p)) => is(k, p),
            _ => false,
        };
        // Styles are found by where they are when they get replaced.
        if kids && legend && Rc::ptr_eq(&b.style, &o.style) && is_same(b, o, changed) && used.insert(was) {
            same[i] = was;
        }
    }
    if same[new.0 as usize - first] == old.0 {
        tree.cut(first);
        return Some(());
    }

    // The new ones among them get linked with those.
    *whole = false;
    let real = |k: BoxId| match same.get((k.0 as usize).wrapping_sub(first)).copied().unwrap_or(NONE) {
        NONE => k,
        i => BoxId(i),
    };
    links.up.resize(total, NONE);
    links.stale.resize(total, links.now);
    let start = tree.get(old).order;
    for &id in &made {
        if same[id.0 as usize - first] != NONE {
            continue;
        }
        let me = if id == new { old } else { id };
        let b = tree.get_mut(id);
        b.children.iter_mut().chain(&mut b.legend).for_each(|k| *k = real(*k));
        for k in b.children.clone().into_iter().chain(b.legend) {
            links.up[k.0 as usize] = me.0;
        }
    }
    // What is gone. All in a box that stays does so, too.
    let mut stays: HashSet<BoxId> = HashSet::default();
    let mut todo = vec![new];
    while let Some(id) = todo.pop() {
        if stays.insert(id) && !kept.contains(&id) {
            let b = tree.get(id);
            todo.extend(b.children.iter().chain(&b.legend).copied());
        }
    }
    for &id in &before {
        let node = if id == old || !stays.contains(&id) { tree.get(id).node.filter(|_| tree.get(id).of.is_none()) } else { None };
        if let Some(n) = node.filter(|_| !matches!(tree.get(id).kind, BoxKind::Text(_))) {
            links.at[n.0 as usize] = NONE;
        }
        if id != old && !stays.contains(&id) {
            tree.bury(id);
            links.dead += 1;
        }
    }
    let root = tree.bury(new);
    *tree.get_mut(old) = root;
    for id in made.iter().copied().filter(|&i| i != new && !stays.contains(&i)) {
        tree.bury(id);
    }
    links.dead += made.iter().filter(|&&i| i == new || !stays.contains(&i)).count();
    let fresh: Vec<BoxId> = made.iter().copied().filter(|&i| i != new && stays.contains(&i)).collect();
    for &i in fresh.iter().chain([&old]) {
        links.found(tree.get(i), i.0);
    }
    for t in tree.collapsing.split_off(0) {
        let t = if t == new { old } else { t };
        if t.0 < first as u32 || stays.contains(&t) {
            tree.collapse_borders(t);
        }
    }

    // Their places in the document lie between those around them.
    let after = follower(tree, links, old);
    number(tree, old, start, after, &kept)?;
    fresh.iter().for_each(|&i| links.stale[i.0 as usize] = links.now);
    links.touch(tree, old, stale);
    Some(())
}

/// The place in the document of what comes after a box and all in it.
fn follower(tree: &BoxTree, links: &Links, id: BoxId) -> u32 {
    let (mut at, mut kids) = (id, Vec::new());
    while let Some(up) = links.up.get(at.0 as usize).copied().filter(|&u| u != NONE).map(BoxId) {
        kids.clear();
        tree.in_order(up, &mut kids);
        // The first one is at the end.
        if let Some(&next) = kids.iter().rposition(|&k| k == at).filter(|&i| i > 0).and_then(|i| kids.get(i - 1)) {
            return tree.get(next).order;
        }
        at = up;
    }
    u32::MAX
}

/// Gives the new boxes in `id` numbers between those that the others have.
fn number(tree: &mut BoxTree, id: BoxId, start: u32, end: u32, kept: &HashSet<BoxId>) -> Option<()> {
    // It keeps its own.
    tree.get_mut(id).order = start;
    let (mut left, mut new, mut last) = (Vec::new(), Vec::new(), start);
    tree.in_order(id, &mut left);
    let flush = |tree: &mut BoxTree, new: &mut Vec<BoxId>, last: u32, end: u32, at_start: bool| {
        let n = new.len() as u32;
        // More may come at the start or the end of a list.
        let step = ((end - last) / (n + 1)).min(16);
        if step == 0 {
            return None;
        }
        let from = if at_start { end - step * (n + 1) } else { last };
        for (i, id) in new.drain(..).enumerate() {
            tree.get_mut(id).order = from + step * (i as u32 + 1);
        }
        Some(())
    };
    // What is in the boxes that stay has numbers up to where the last one is.
    let mut within: Option<BoxId> = None;
    let (mut before, mut at_start) = (id, false);
    let mut kids = Vec::new();
    let mut last_in = |tree: &BoxTree, mut id: BoxId| {
        loop {
            kids.clear();
            tree.in_order(id, &mut kids);
            match kids.first() {
                Some(&k) => id = k,
                None => return tree.get(id).order,
            }
        }
    };
    while let Some(id) = left.pop() {
        let order = tree.get(id).order;
        if order != 0 {
            if order <= last {
                return None;
            }
            flush(tree, &mut new, last, order, at_start)?;
            last = order;
            before = id;
            within = kept.contains(&id).then_some(id);
            if within.is_some() {
                continue;
            }
        } else {
            if let Some(k) = within.take() {
                last = last_in(tree, k);
            }
            if new.is_empty() {
                let b = tree.get(before);
                at_start = b.children.first() == Some(&id) && b.children.len() > 1;
            }
            new.push(id);
        }
        tree.in_order(id, &mut left);
    }
    if let (Some(k), false) = (within, new.is_empty()) {
        last = last_in(tree, k);
    }
    flush(tree, &mut new, last, end, at_start)
}
