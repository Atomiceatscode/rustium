//! Layout: box tree construction and the CSS formatting contexts.
//!
//! [`layout_document`] produces a tree of positioned [`Fragment`]s. Every
//! fragment's position is relative to the border box of its parent.

mod glyphs;
mod recent;
mod kids;
mod patch;
mod again;
mod align;
mod anchor;
mod bidi;
mod block;
mod boxes;
mod columns;
mod combine;
mod decor;
mod fallback;
mod flex;
mod fonts;
mod framesets;
mod grid;
mod initial;
mod inline;
pub mod letters;
mod matching;
mod math;
mod operators;
mod pages;
mod palette;
mod spacing;
mod shape;
mod sticky;
mod table;
mod turn;
pub mod woff;

pub use again::{difference, Kept};
pub use glyphs::Glyphs;
pub use boxes::{BROKEN, BoxId, BoxKind, BoxNode, BoxTree, Replaced, Shape};
pub use anchor::is_anchored;
pub use bidi::{order as visual_order, text_levels};
pub use sticky::{steps, stick};
pub use grid::UsedTracks;
pub use matching::{face_distance, Offer, Wish};
pub use palette::FontNames;
pub use fonts::{look_for_fonts, ColorLayer, FaceId, FontContext, FontMetrics, Glyph, PageUnits, ShapedText, WebFont, WebFontSource};
pub use rustybuzz::ttf_parser::OutlineBuilder;

pub use kids::{bit_of, bit_of_style, marks, Kids};
use boxes::ControlSize;
pub use decor::{decoration, Decoration, LineLook, Marks, UnderlinePlace};
use rustium_css::flow::Turn;
use rustium_css::selector::PseudoElement;
use rustium_css::style::*;
use rustium_css::{Basis, Color, ComputedStyle, Lp, Size, StyleTree};
use rustium_dom::{Document, NodeId, QuirksMode};
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub glyphs: Glyphs,
    /// Whether it runs to the left.
    pub rtl: bool,
    pub font_size: f32,
    /// Where the glyphs end, which a space may follow.
    pub ink: f32,
    /// Distance from the top of the fragment to the baseline.
    pub baseline: f32,
    pub decorations: Vec<Decoration>,
    pub marks: Option<Box<Marks>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FragmentKind {
    Box,
    /// One line's piece of an inline element. The flags say whether it has
    /// the element's left and right edges, and `beside` how wide the pieces
    /// before and after it are, if it has a background image.
    Inline { left: bool, right: bool, beside: [f32; 2] },
    Text(TextRun),
    Replaced(Replaced),
    /// A list marker that is not text.
    Shape(Shape),
}

#[derive(Clone, Debug)]
pub struct Fragment {
    /// Border box, relative to the parent fragment's border box.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub style: Rc<ComputedStyle>,
    pub node: Option<NodeId>,
    /// The inline element that this holds blocks of, or is a piece around some.
    pub split: Option<NodeId>,
    /// The pseudo-element that this is the box of.
    pub of: Option<(NodeId, PseudoElement)>,
    pub kind: FragmentKind,
    pub children: Kids,
    /// The `foreignObject` elements inside an SVG element.
    pub foreign: Kids,
    /// Positioned relative to the viewport rather than the page.
    pub fixed: bool,
    /// Where its box comes in the document. Boxes on the same layer are
    /// painted in this order.
    pub order: u32,
    /// A control, which is never divided.
    solid: bool,
    /// How far a sticky box has been moved from its place.
    pub stuck: (f32, f32),
    /// The only parts that show the background, for rows and columns: the
    /// borders of the cells in it.
    pub parts: Option<Rc<[[f32; 4]]>>,
    /// Not shown at all, for `position-visibility`.
    pub hidden: bool,
    /// Padding resolved to pixels, for painting replaced content.
    pub padding: [f32; 4],
    pub margin: [f32; 4],
    /// Space taken by scroll bars, or kept for them.
    pub bars: [f32; 4],
    /// Where the content in the normal flow is in a scroll container, with its
    /// margins and the padding around it, as if none of it was moved: left,
    /// top, right and bottom. In other boxes this is the area of the lines.
    pub flow: Option<[f32; 4]>,
    /// What there is around the box's own border and background on each side:
    /// table captions, for one.
    pub outside: [f32; 4],
    /// What the box has in other columns or on other pages.
    pub beyond: Option<Box<Beyond>>,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    /// Where the first and last line are across, if they run down.
    side_baselines: [Option<f32>; 2],
    /// The columns and rows of a grid.
    pub tracks: Option<Rc<[UsedTracks; 2]>>,
    /// Where the columns are, if there are any: left, top, width and height
    /// from its border box on.
    pub columns: Option<Rc<[[f32; 4]]>>,
    /// Absolutely positioned boxes still waiting for their containing block,
    /// with their static position relative to this fragment.
    pending: Vec<Pending>,
    /// Where the lines start, and the last one ends, for columns to break at.
    lines: Option<Box<[f32]>>,
    /// Stands for this box, which will span all columns.
    spanner: Option<BoxId>,
    /// The content of a box with columns in other columns, before it was divided.
    nested: Option<Box<columns::Strip>>,
    /// How far inside of its containing block the grid area is that the box is
    /// placed in: top, right, bottom and left.
    pub area: Option<Box<[f32; 4]>>,
    /// How a part of a formula leans.
    lean: Option<Box<math::Lean>>,
    /// How it came about, if that can be told.
    made: Option<Box<again::Made>>,
}

/// What a part of a divided box does not have of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Beyond {
    /// How far the box goes on on each side.
    pub sizes: [f32; 4],
    /// The width of the border there.
    pub border: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    id: BoxId,
    x: f32,
    y: f32,
    /// The edges of its grid area, infinite where that is the padding edge.
    area: Option<[f32; 4]>,
    /// Its alignment there, on both axes.
    spot: Option<[align::Spot; 2]>,
    /// The inline box that it is positioned in, if that is in pieces.
    within: Option<BoxId>,
}

impl Pending {
    /// Where a block would have started.
    fn at_start(id: BoxId, cw: f32, y: f32, rtl: bool) -> Pending {
        let spot = rtl.then(|| [align::Spot::default().mirrored(true), align::Spot::default()]);
        Pending { id, x: if rtl { cw } else { 0.0 }, y, area: None, spot, within: None }
    }
}

/// Border and padding plus margins, with `auto` margins as zero.
#[derive(Clone, Copy, Debug, Default)]
struct Edges {
    margin: [f32; 4],
    border: [f32; 4],
    padding: [f32; 4],
    /// Scroll bars.
    bars: [f32; 4],
    /// Vertical margins that take nothing from what the box can fill,
    /// because they are part of those of its parent.
    shared: f32,
}

/// A 4×4 matrix in the order of CSS `matrix3d()`.
pub type Space = [f32; 16];

/// What painting knows about transforms.
#[derive(Clone, Copy, Debug)]
pub struct Spaces {
    /// The space of a box with these edges, and that of what is in it, given
    /// the space around it.
    pub enter: fn(&ComputedStyle, [f32; 4], &Space) -> (Space, Space),
    /// The box around some edges once they are seen.
    pub bounds: fn(&Space, [f32; 4]) -> [f32; 4],
}

/// Which boxes have scroll bars, vertical and horizontal.
#[derive(Clone, Debug, Default)]
pub struct Scrollbars {
    /// How to work with transforms, which boxes that others place need.
    pub spaces: Option<Spaces>,
    /// How wide they usually are.
    pub size: f32,
    pub elements: HashMap<NodeId, [bool; 2]>,
    /// Pickers, and the edges of what they belong to in the viewport.
    pub anchored: HashMap<NodeId, [f32; 4]>,
    /// The elements that others are placed by without naming them.
    pub implicit: HashMap<NodeId, NodeId>,
    /// How far elements and the page are scrolled, if that matters.
    pub scrolls: HashMap<NodeId, (f32, f32)>,
    pub page_scroll: (f32, f32),
    /// The element whose text the user edits, which shows all of it.
    pub editing: Option<NodeId>,
    /// The elements with `content-visibility: auto` that show their contents.
    pub shown: HashSet<NodeId>,
    /// Those that do not, but whose contents have to have places.
    pub opened: HashSet<NodeId>,
    /// How large the contents of elements were last.
    pub remembered: HashMap<NodeId, [Option<f32>; 2]>,
    /// The `position-try-fallbacks` of boxes, and which one was used last.
    pub tried: HashMap<(NodeId, Option<rustium_css::selector::PseudoElement>), Tried>,
}

/// Some `position-try-fallbacks` with the number of the one in use, zero
/// being the style without them.
pub type Tried = (Rc<[rustium_css::tokenizer::Token]>, usize);

/// What has become of a box that is placed by others.
#[derive(Clone, Debug)]
pub struct Placed {
    pub of: (NodeId, Option<rustium_css::selector::PseudoElement>),
    /// With the values that anchors gave, for its size, margins and insets.
    pub style: Rc<ComputedStyle>,
    pub inset: [Option<f32>; 4],
    pub size: (f32, f32),
    pub margin: [f32; 4],
    pub padding: [f32; 4],
    pub used: Option<Tried>,
    /// It has room there, or had before.
    pub fits: bool,
}

impl Edges {
    /// What surrounds the content on one side.
    fn bp(&self, side: usize) -> f32 {
        self.border[side] + self.padding[side] + self.bars[side]
    }
    /// Border and padding alone, which `box-sizing` is about.
    fn box_h(&self) -> f32 {
        self.bp_h() - self.bars[LEFT] - self.bars[RIGHT]
    }
    fn box_v(&self) -> f32 {
        self.bp_v() - self.bars[TOP] - self.bars[BOTTOM]
    }
    fn bp_h(&self) -> f32 {
        self.bp(LEFT) + self.bp(RIGHT)
    }
    fn bp_v(&self) -> f32 {
        self.bp(TOP) + self.bp(BOTTOM)
    }
    fn margin_h(&self) -> f32 {
        self.margin[LEFT] + self.margin[RIGHT]
    }
    fn margin_v(&self) -> f32 {
        self.margin[TOP] + self.margin[BOTTOM]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Width {
    /// Block-level: `auto` fills the containing block.
    Fill,
    /// `auto` shrinks to fit the given available width.
    Shrink(f32),
    /// The border-box width is already decided by the parent.
    Exact(f32),
}

/// Constraints on an independently laid out box.
#[derive(Clone, Copy, Debug)]
struct Constraint {
    /// Containing block size, for percentages.
    cbw: f32,
    cbh: Option<f32>,
    width: Width,
    /// Border-box height decided by the parent.
    height: Option<f32>,
    /// Ignore the `height` property, to find the height of the content.
    auto_height: bool,
    /// The same for the `width` property.
    auto_width: bool,
    /// Percentages of the children are not of the height decided by the
    /// parent, as that depends on their content.
    loose: bool,
    /// Ignore the limits of the height.
    unlimited: bool,
}

impl Constraint {
    fn new(cbw: f32, cbh: Option<f32>, width: Width) -> Self {
        Constraint { cbw, cbh, width, height: None, auto_height: false, auto_width: false, loose: false, unlimited: false }
    }

    fn key(&self) -> [u32; 6] {
        // NaN marks an absent value; no real size is NaN.
        let opt = |v: Option<f32>| v.unwrap_or(f32::NAN).to_bits();
        let (kind, w) = match self.width {
            Width::Fill => (0, 0.0),
            Width::Shrink(w) => (1, w),
            Width::Exact(w) => (2, w),
        };
        [self.cbw.to_bits(), opt(self.cbh), kind, w.to_bits(), opt(self.height), [self.auto_height, self.auto_width, self.loose, self.unlimited].iter().fold(0, |bits, &b| bits << 1 | b as u32)]
    }
}

/// The widths that content asks for, and the heights that they are for if
/// those make a difference: see `Layouter::basis` and `Layouter::forced`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Intrinsic {
    widths: (f32, f32),
    heights: Option<(Option<f32>, Option<f32>)>,
}

/// The outcome of a trial layout.
#[derive(Clone, Copy, Debug)]
struct Measured {
    w: f32,
    h: f32,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    side_baselines: [Option<f32>; 2],
}

/// The shape in `shape-outside` of a float: polygons from its border box.
pub type Shapes<'a> = &'a dyn Fn(&Fragment) -> Option<Vec<Vec<(f32, f32)>>>;
/// What a loaded image says about its own size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub size: (f32, f32),
    /// Width to height, if it keeps that.
    pub ratio: Option<f32>,
    /// It has only a ratio, and takes the space that there is.
    pub fills: bool,
    /// It has its sides swapped, unless `image-orientation` is `none`.
    pub swapped: bool,
}
pub type ImageSizes<'a> = &'a dyn Fn(&str) -> Option<Outline>;

/// Whether images are shown as their files have them.
pub fn is_plain(s: &ComputedStyle) -> bool {
    !s.raw.is_empty() && matches!(s.raw("image-orientation").map(|t| &**t), Some([rustium_css::tokenizer::Token::Ident(v)]) if v.eq_ignore_ascii_case("none"))
}

struct Layouter<'a> {
    tree: &'a BoxTree,
    doc: &'a Document,
    styles: &'a StyleTree,
    placed: &'a mut Vec<Placed>,
    /// The elements that boxes can be placed by without naming them.
    origins: Vec<NodeId>,
    quirks: bool,
    fonts: &'a mut FontContext,
    images: &'a again::Watched<'a>,
    shapes: Shapes<'a>,
    bars: &'a Scrollbars,
    /// The last layout, and whether this one can be used again.
    last: Option<&'a again::Again<'a>>,
    keeps: bool,
    /// How many boxes there were before layout added some.
    boxes: usize,
    /// The baseline of the block itself on the line that is being put together.
    line_baseline: f32,
    /// What is between the text being placed and its emphasis marks.
    mark_lift: f32,
    /// Text decorations propagated from block ancestors.
    decorations: Vec<Decoration>,
    /// Shaped inline content, by container.
    segments: HashMap<BoxId, Rc<Vec<inline::Segment>>>,
    /// Trial layouts. Flex, grid and table containers measure their items
    /// before placing them; without this, nesting would cost exponential time.
    measured: HashMap<again::Trial, Measured>,
    /// The tracks that subgrids take from their containers.
    subgrids: grid::Subgrids,
    /// The line that is placed will be cut off.
    cutting: bool,
    /// The block whose line comes next.
    dots_of: Option<BoxId>,
    /// Lines left before `-webkit-line-clamp` cuts the text off.
    clamp: Option<u32>,
    /// Whether the last line that is left loses what is below its text.
    clamp_trim: bool,
    /// How large the next box is to become, if it is an operator.
    stretch: Option<math::Stretch>,
    window: (f32, f32),
    /// It is about how wide formulas want to be.
    preferring: bool,
    /// A box whose first and last lines lose what `text-box-trim` of an
    /// ancestor says.
    trim: Option<(BoxId, [bool; 2])>,
    /// The boxes whose margins at the start and the end are gone because of
    /// `margin-trim`.
    trimmed: HashMap<BoxId, [bool; 2]>,
    /// The line being placed is the first of these.
    trims_start: bool,
    /// How much `text-box-trim` takes from the start and end of the line that
    /// was placed last.
    slack: [f32; 2],
    /// The last box with vertical margins that can be part of those of its
    /// parent.
    joined: Option<(BoxId, [bool; 2])>,
    /// How much more room than its containing block a box that stretches has.
    reach: Option<(BoxId, f32)>,
    /// Inside of columns, which need to know where lines start.
    in_columns: bool,
    /// An inline element with a background image takes more than one line.
    sliced: bool,
    /// Boxes with `column-span: all` leave the columns: nothing between here
    /// and the columns starts a formatting context.
    spans: bool,
    /// The size of the screen, and what percentages of margins and padding
    /// refer to in boxes with another writing mode than what they are in.
    view: (f32, f32),
    bases: HashMap<BoxId, f32>,
    /// How long lines can be in boxes where they go down, if that is known.
    rooms: HashMap<BoxId, f32>,
    /// For the widths of content: the height of what the box is in, if that is
    /// known, and the height that the box itself has been given.
    basis: Option<f32>,
    forced: Option<f32>,
    /// Whether somebody has looked at these.
    asked: bool,
    /// There are annotations, which can be in the space between boxes.
    rubies: bool,
    /// The free space right before the box that comes next: what the box
    /// before it has left, and the margins between them.
    ahead: (f32, f32),
    /// The free space at the end of the block that was laid out last.
    behind: f32,
    /// How far the annotations of a block with lines may go up from its first
    /// line, and down from the last.
    room: [f32; 2],
}

/// Lays out a styled document. The result's size covers the whole page.
/// `kept` and `old` are what the last layout of the same document left.
pub fn layout_document(
    doc: &Document,
    styles: &StyleTree,
    fonts: &mut FontContext,
    images: ImageSizes,
    shapes: Shapes,
    bars: &Scrollbars,
    placed: &mut Vec<Placed>,
    width: f32,
    height: f32,
    kept: &mut Kept,
    mut old: Option<Fragment>,
) -> Option<Fragment> {
    placed.clear();
    kept.catch_up();
    let all = styles;
    let view = (width, height);
    let quirks = doc.quirks == QuirksMode::Quirks;
    let version = fonts.web_version;
    let images = &again::Watched { from: images, seen: Default::default() };
    let known = if old.is_some() { kept.patch(doc, styles, bars, images, version, view) } else { None };
    let same = known.is_some();
    let ((tree, root), (styles, turn, course)) = match known {
        // Nothing of this is unusual then.
        Some(k) => (k, Default::default()),
        None => {
            let (mut tree, root) = BoxTree::build(doc, styles, bars, &mut kept.derived)?;
            combine::squeeze(&mut tree, fonts);
            initial::enlarge(&mut tree, fonts);
            if quirks {
                fill_viewport(doc, &mut tree, root, width, height);
            }
            fill_drawing(doc, &mut tree, root, width, height);
            framesets::place(doc, &mut tree, root, width, height);
            let oriented = tree.orient(doc, root);
            for t in std::mem::take(&mut tree.collapsing) {
                let t = if let BoxKind::Turned(inner) = tree.get(t).kind { inner } else { t };
                tree.collapse_borders(t);
            }
            ((tree, root), oriented)
        }
    };
    let (width, height) = turn.inverse().size(view);
    let of = tree.all().filter(|_| !same).filter_map(|b| b.of.filter(|_| b.style.is_out_of_flow() && anchor::is_anchored(&b.style))).map(|o| o.0);
    let origins = of.chain(bars.implicit.values().copied()).collect();
    let keeps = same || again::can_keep(&tree, bars, turn);
    if let Some(f) = old.as_mut().filter(|f| same && sticky::is_stuck(f)) {
        sticky::put_back(f);
    }
    let last = old.as_ref().filter(|_| keeps).and_then(|old| again::Again::new(kept, old, &tree, root, bars, images, quirks, version, same));
    let mut l = Layouter {
        last: last.as_ref(),
        keeps,
        boxes: tree.all().count(),
        rubies: tree.all().any(|b| b.style.display == Display::RubyText),
        ahead: (0.0, 0.0),
        behind: 0.0,
        room: [0.0; 2],
        tree: &tree,
        doc,
        styles: all,
        placed,
        origins,
        quirks,
        fonts,
        images,
        shapes,
        bars,
        line_baseline: 0.0,
        mark_lift: 0.0,
        decorations: Vec::new(),
        segments: HashMap::default(),
        measured: HashMap::default(),
        subgrids: HashMap::default(),
        cutting: false,
        dots_of: None,
        clamp: None,
        clamp_trim: false,
        stretch: None,
        window: (width, height),
        preferring: false,
        trim: None,
        trimmed: HashMap::default(),
        trims_start: false,
        slack: [0.0; 2],
        joined: None,
        reach: None,
        in_columns: false,
        sliced: false,
        spans: false,
        view,
        bases: HashMap::default(),
            rooms: HashMap::default(),
            basis: None,
            forced: None,
            asked: false,
    };
    l.trim_margins();
    let c = Constraint::new(width, Some(height), Width::Fill);
    let mut style = ComputedStyle::default();
    let text = Rc::make_mut(&mut style.text);
    (text.writing_mode, text.rtl) = (course.mode, course.rtl);
    let mut page = Fragment::new(Rc::new(style), None, width, height);
    let e = l.edges(root, width);
    let (away, float) = (l.style(root).is_out_of_flow(), l.style(root).float);
    let mut frag = if away {
        l.layout_absolute(Pending::at_start(root, width, 0.0, course.rtl), width, height, course.rtl)
    } else {
        l.layout(root, if float == Float::None { c } else { Constraint::new(width, Some(height), Width::Shrink(width)) })
    };
    if !away {
        let right = if float == Float::None { course.rtl } else { float == Float::Right };
        frag.x = if right { width - frag.w - e.margin[RIGHT] } else { e.margin[LEFT] };
        frag.y = e.margin[TOP];
    }
    let bottom = frag.y + frag.h + e.margin[BOTTOM];
    if frag.style.position == Position::Relative {
        let (dx, dy) = relative_offset(&frag.style, width, Some(height));
        frag.x += dx;
        frag.y += dy;
    }
    let mut pending = page.adopt(frag);
    page.h = height.max(bottom);
    // Whatever is left is positioned against the initial containing block.
    // These boxes may in turn contain fixed ones.
    pending.sort_by_key(|p| std::cmp::Reverse((tree.get(p.id).order, p.id)));
    while let Some(mut p) = pending.pop() {
        if tree.get(p.id).node.and_then(|n| doc.element(n)).is_some_and(|e| e.state.layer != 0) {
            // The top layer starts from here too.
            p = Pending::at_start(p.id, width, 0.0, course.rtl);
        }
        let mut f = if anchor::is_anchored(l.style(p.id)) {
            sticky::stick(&mut page, turn.inverse(), &l.bars.scrolls, l.bars.page_scroll, (width, height));
            let anchors = l.anchors_in(&page, turn.inverse());
            let fixed = l.style(p.id).position == Position::Fixed;
            l.layout_anchored(p, &anchor::Scene { anchors: &anchors, around: [0.0, 0.0, width, height], rtl: course.rtl, page: Some(fixed) })
        } else {
            l.layout_absolute(p, width, height, course.rtl)
        };
        f.fixed = f.style.position == Position::Fixed;
        pending.extend(page.adopt(f));
    }
    turn::turn_page(&mut page, turn, view);
    styles.restore(&mut page);
    let measured = std::mem::take(&mut l.measured);
    l.fonts.recent = Vec::new();
    drop(l);
    drop(last);
    kept.store(keeps, tree, root, measured, images.seen.take(), doc, all, bars, view, version, same);
    Some(page)
}

/// A drawing that is a document of its own is as tall as the viewport unless
/// it says otherwise, and in an `<object>` or `<embed>` always fills it.
fn fill_drawing(doc: &Document, tree: &mut BoxTree, root: BoxId, width: f32, height: f32) {
    let is_drawing = |t: &BoxTree, id: BoxId| matches!(t.get(id).kind, BoxKind::Replaced(Replaced::Svg { .. }));
    let all = std::iter::once(root).chain(tree.get(root).children.iter().copied());
    let Some(id) = all.into_iter().find(|&id| is_drawing(tree, id)) else { return };
    let Some(n) = tree.get(id).node.filter(|&n| doc.parent(n).is_none_or(|p| doc.element(p).is_none())) else { return };
    let held = doc.element(n).is_some_and(|e| e.state.framed);
    let s = &tree.get(id).style;
    let tall = s.height == Size::Auto && !s.is_out_of_flow();
    if !held && !tall {
        return;
    }
    let s = Rc::make_mut(&mut tree.get_mut(id).style);
    s.height = Size::Lp(Lp::px(height));
    if held || s.width == Size::Auto {
        s.width = Size::Lp(Lp::px(width));
    }
}

/// In quirks mode the root and body elements are at least as tall as the
/// viewport (Quirks Mode Standard §3.6 and §3.7).
fn fill_viewport(doc: &Document, tree: &mut BoxTree, root: BoxId, width: f32, height: f32) {
    let mut room = height;
    let is_body = |t: &BoxTree, id: BoxId| t.get(id).node.is_some_and(|n| doc.is_html(n, "body"));
    let body = tree.get(root).children.iter().copied().find(|&k| is_body(tree, k));
    for id in [Some(root), body].into_iter().flatten() {
        let s = &tree.get(id).style;
        if s.height != Size::Auto || s.is_floating() || s.is_out_of_flow() {
            return;
        }
        let margin = |i: usize| if let Size::Lp(l) = &s.margin[i] { l.resolve(width) } else { 0.0 };
        room -= margin(TOP) + margin(BOTTOM);
        let bp = s.border(TOP) + s.border(BOTTOM) + s.padding[TOP].resolve(width) + s.padding[BOTTOM].resolve(width);
        let min = if s.border_box { room } else { room - bp };
        if min > 0.0 && matches!(s.min_height, Size::Auto) {
            Rc::make_mut(&mut tree.get_mut(id).style).min_height = Size::Lp(Lp::px(min));
        }
        room -= bp;
    }
}

impl Fragment {
    /// An inline element without content, padding or borders leaves no box.
    pub fn is_empty_inline(&self) -> bool {
        matches!(self.kind, FragmentKind::Inline { .. }) && self.children.is_empty() && self.w == 0.0
    }

    /// The fragment of a box.
    fn of(b: &BoxNode, w: f32, h: f32) -> Self {
        Fragment { solid: b.control.is_some(), order: b.order, split: b.split, of: b.of, ..Fragment::new(b.style.clone(), b.node, w, h) }
    }

    fn new(style: Rc<ComputedStyle>, node: Option<NodeId>, w: f32, h: f32) -> Self {
        Fragment {
            x: 0.0,
            y: 0.0,
            w,
            h,
            style,
            node,
            split: None,
            of: None,
            kind: FragmentKind::Box,
            children: Kids::new(),
            foreign: Kids::new(),
            fixed: false,
            hidden: false,
            order: 0,
            solid: false,
            stuck: (0.0, 0.0),
            parts: None,
            padding: [0.0; 4],
            margin: [0.0; 4],
            bars: [0.0; 4],
            flow: None,
            outside: [0.0; 4],
            first_baseline: None,
            last_baseline: None,
            side_baselines: [None; 2],
            tracks: None,
            columns: None,
            pending: Vec::new(),
            lines: None,
            spanner: None,
            nested: None,
            beyond: None,
            area: None,
            lean: None,
            made: None,
        }
    }

    /// Adds a part of a table that is laid out next to this one.
    fn hold(&mut self, mut f: Fragment, cbw: f32) {
        f.x -= self.x;
        f.y -= self.y;
        if f.style.position == Position::Relative {
            let (dx, dy) = relative_offset(&f.style, cbw, None);
            f.x += dx;
            f.y += dy;
        }
        self.first_baseline = self.first_baseline.or(f.first_baseline.map(|b| b + f.y));
        self.last_baseline = f.last_baseline.map(|b| b + f.y).or(self.last_baseline);
        let pending = self.adopt(f);
        self.pending.extend(pending);
    }

    /// Adds a child whose position is already set, returning its pending
    /// absolute boxes in this fragment's coordinates.
    fn adopt(&mut self, mut child: Fragment) -> Vec<Pending> {
        let pending = child.take_pending();
        self.children.push(child);
        pending
    }

    fn take_pending(&mut self) -> Vec<Pending> {
        let (x, y) = (self.x, self.y);
        std::mem::take(&mut self.pending).into_iter().map(|p| Pending { x: p.x + x, y: p.y + y, area: None, ..p }).collect()
    }
}

/// The result of laying out a box's contents, in content-box coordinates.
#[derive(Default)]
struct Contents {
    children: Kids,
    pending: Vec<Pending>,
    height: f32,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    lines: Option<Box<[f32]>>,
    tracks: Option<Rc<[UsedTracks; 2]>>,
    columns: Vec<[f32; 4]>,
    nested: Option<Box<columns::Strip>>,
}

impl Contents {
    /// Adds a positioned child, applying relative offsets.
    fn push(&mut self, mut f: Fragment, cbw: f32, cbh: Option<f32>) {
        if matches!(f.style.position, Position::Relative) {
            let (dx, dy) = relative_offset(&f.style, cbw, cbh);
            f.x += dx;
            f.y += dy;
        }
        let in_flow = !f.style.is_floating();
        if in_flow {
            if self.first_baseline.is_none() {
                self.first_baseline = f.first_baseline.map(|b| b + f.y);
            }
            if let Some(b) = f.last_baseline {
                self.last_baseline = Some(b + f.y);
            }
        }
        self.pending.extend(f.take_pending());
        self.children.push(f);
    }
}

/// The room that the normal flow takes in a scroll container, in which
/// percentages are of `cw` and `ch`.
fn flow_area(f: &Fragment, blocks: Option<f32>, padded: bool, cw: f32, ch: Option<f32>) -> Option<[f32; 4]> {
    let mut all: Option<[f32; 4]> = None;
    let real = |c: &&Fragment| !c.style.is_out_of_flow() && !matches!(c.kind, FragmentKind::Shape(_));
    for c in f.children.iter().filter(real) {
        let text = matches!(c.kind, FragmentKind::Text(_));
        let (dx, dy) = if c.style.position == Position::Relative && !text { relative_offset(&c.style, cw, ch) } else { (0.0, 0.0) };
        let m = if text { [0.0; 4] } else { c.margin };
        let (x, y) = (c.x - dx, c.y - dy);
        let r = [x - m[LEFT], y - m[TOP], x + c.w + m[RIGHT], y + c.h + m[BOTTOM]];
        let a = all.get_or_insert(r);
        *a = [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])];
    }
    for &[x, y, w, h] in f.columns.iter().flat_map(|l| l.iter()) {
        let a = all.get_or_insert([x, y, x + w, y + h]);
        *a = [a[0].min(x), a[1].min(y), a[2].max(x + w), a[3].max(y + h)];
    }
    // Margins of blocks collapse, so their edges do not say it.
    if let (Some(end), Some(a)) = (blocks, &mut all) {
        a[3] = end;
    }
    let p = if padded { f.padding } else { [0.0; 4] };
    all.map(|a| [a[0] - p[LEFT], a[1] - p[TOP], a[2] + p[RIGHT], a[3] + p[BOTTOM]])
}

/// What can be scrolled to in a box, given the edges of its padding.
fn scrollable_area(f: &Fragment, [l, t, r, b]: [f32; 4]) -> [f32; 4] {
    let (mut x, mut y, mut w, mut h) = (l, t, r, b);
    // Some are filled from the other end, and scroll that way.
    let way = f.style.flex_direction;
    let flex = matches!(f.style.display, Display::Flex | Display::InlineFlex);
    let left = f.style.text.rtl != (flex && way == FlexDirection::RowReverse);
    let up = flex && way == FlexDirection::ColumnReverse;
    for c in f.children.iter().filter(|c| !c.style.is_out_of_flow()) {
        let (dx, dy) = if c.style.position == Position::Relative { relative_offset(&c.style, r - l, None) } else { (0.0, 0.0) };
        if left {
            x = x.min(c.x - dx - c.margin[LEFT] - f.padding[LEFT]);
        } else {
            w = w.max(c.x - dx + c.w + c.margin[RIGHT] + f.padding[RIGHT]);
        }
        if up {
            y = y.min(c.y - dy - c.margin[TOP] - f.padding[TOP]);
        } else {
            h = h.max(c.y - dy + c.h + c.margin[BOTTOM] + f.padding[BOTTOM]);
        }
    }
    [x, y, w, h]
}

fn relative_offset(s: &ComputedStyle, cbw: f32, cbh: Option<f32>) -> (f32, f32) {
    let get = |i: usize, basis: Option<f32>| definite(&s.inset[i], basis);
    let dx = get(LEFT, Some(cbw)).or(get(RIGHT, Some(cbw)).map(|v| -v)).unwrap_or(0.0);
    let dy = get(TOP, cbh).or(get(BOTTOM, cbh).map(|v| -v)).unwrap_or(0.0);
    (dx, dy)
}

/// How much longer than its line text may be. Sizes are cut down to a 64th of
/// a pixel, and what is as wide as its own text has to fit.
pub(crate) const SLACK: f32 = 1.0 / 64.0 + 0.0005;

/// Cuts a length to a multiple of 1/64 pixel. Chrome's layout works in these
/// units, and over a long page the difference adds up to whole pixels.
pub(crate) fn unit(v: f32) -> f32 {
    (v * 64.0).trunc() / 64.0
}

pub(crate) fn nearest_unit(v: f32) -> f32 {
    (v * 64.0).round() / 64.0
}

/// Rounds up to a multiple of 1/64 pixel, as the widths of text do.
pub(crate) fn unit_up(v: f32) -> f32 {
    (v * 64.0 - 0.002).ceil() / 64.0
}

/// Resolves a size that does not depend on content.
fn definite(s: &Size, basis: Option<f32>) -> Option<f32> {
    match s {
        Size::Lp(l) if l.has_pct() => basis.map(|b| unit(l.resolve(b))),
        Size::Lp(l) => Some(unit(l.resolve(0.0))),
        Size::Stretch => basis,
        _ => None,
    }
}

/// A height as that of the border box. `content` is what it is if the content
/// decides, once that is known.
fn height_of(s: &ComputedStyle, size: &Size, cbh: Option<f32>, e: &Edges, content: Option<f32>) -> Option<f32> {
    match size {
        Size::Auto => None,
        Size::Lp(_) => definite(size, cbh).map(|h| Layouter::to_border_box(s, h, e.box_v())),
        Size::Stretch => cbh.map(|h| (h - e.margin_v() + e.shared).max(e.bp_v())),
        Size::Calc(c) => {
            let outer = |h: f32| h - if s.border_box { 0.0 } else { e.box_v() };
            let inner = match &c.basis {
                Basis::Any => 0.0,
                Basis::Percent if cbh.is_none() => return content,
                Basis::Percent => cbh?,
                Basis::Of(Size::Lp(l)) if !l.has_pct() || cbh.is_some() => l.resolve(cbh.unwrap_or(0.0)).max(0.0),
                Basis::Content | Basis::Of(Size::Auto) => outer(content?),
                Basis::Of(z) => outer(height_of(s, z, cbh, e, content).or(content)?),
            };
            // Percentages of nothing known are nothing.
            Some(Layouter::to_border_box(s, c.made.sized(inner, cbh.unwrap_or(0.0)), e.box_v()))
        }
        _ => content,
    }
}

impl<'a> Layouter<'a> {
    /// Whether a box is laid out by a flex or grid container.
    fn is_item(&self, b: &BoxNode) -> bool {
        let parent = b.node.and_then(|n| self.doc.flat_parent(n)).and_then(|n| self.styles.get(n));
        parent.is_some_and(|s| matches!(s.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid))
    }
    fn style(&self, id: BoxId) -> &'a ComputedStyle {
        &self.tree.get(id).style
    }

    fn edges(&self, id: BoxId, cbw: f32) -> Edges {
        let s = self.style(id);
        let cbw = if self.bases.is_empty() { cbw } else { self.bases.get(&id).copied().unwrap_or(cbw) };
        let mut e = Edges::default();
        for i in 0..4 {
            // Percentages of margins and padding refer to the width on all sides.
            e.margin[i] = definite(&s.margin[i], Some(cbw)).unwrap_or(0.0);
            e.padding[i] = unit(s.padding[i].resolve(cbw).max(0.0));
            e.border[i] = s.border(i);
        }
        if !self.trimmed.is_empty() {
            let [top, bottom] = self.trimmed.get(&id).copied().unwrap_or_default();
            if top {
                e.margin[TOP] = 0.0;
            }
            if bottom {
                e.margin[BOTTOM] = 0.0;
            }
        }
        if let Some((_, open)) = self.joined.filter(|j| j.0 == id) {
            e.shared = [TOP, BOTTOM].into_iter().zip(open).filter(|o| o.1).map(|o| e.margin[o.0]).sum();
        }
        if let Some((_, more)) = self.reach.filter(|r| r.0 == id) {
            e.shared += more;
        }
        // Menus keep their text clear of the arrow.
        if s.appearance == Appearance::Select {
            let given = [false, true].map(|w| !s.raw.is_empty() && s.has_contained_size(w));
            for (i, own) in [1.0, 16.0, 1.0, 4.0].into_iter().enumerate().filter(|(i, _)| !given[i % 2]) {
                e.padding[i] += own;
            }
        }
        // Cells in a collapsed table have no spacing; table boxes themselves
        // have no padding in that mode.
        if self.tree.get(id).kind == BoxKind::Table && s.text.border_collapse {
            e.padding = [0.0; 4];
        }
        if s.is_scroll_container() && self.bars.size > 0.0 {
            let on = self.tree.get(id).node.and_then(|n| self.bars.elements.get(&n)).copied().unwrap_or_default();
            let (stable, both) = s.gutters();
            if stable || on != [false; 2] {
                let wide = s.bar_width(self.bars.size);
                let (down, rtl) = (s.is_vertical(), s.text.rtl);
                let across = if down == s.turn.swap { s.overflow_y } else { s.overflow_x };
                let kept = stable && matches!(across, Overflow::Auto | Overflow::Scroll | Overflow::Hidden);
                let mut sides = [false, on[0] || kept && !down, on[1] || kept && down, false];
                if rtl && !down {
                    sides.swap(LEFT, RIGHT);
                }
                if kept && both {
                    let (a, b) = if down { (TOP, BOTTOM) } else { (LEFT, RIGHT) };
                    (sides[a], sides[b]) = (true, true);
                }
                e.bars = s.turn.inverse().sides(&sides.map(|on| if on { wide } else { 0.0 }));
            }
        }
        e
    }

    /// Converts a specified width or height to a border-box size.
    fn to_border_box(s: &ComputedStyle, v: f32, bp: f32) -> f32 {
        if s.border_box {
            v.max(bp)
        } else {
            v.max(0.0) + bp
        }
    }

    /// Resolves a width property to a border-box width.
    fn resolve_width(&mut self, id: BoxId, size: &Size, cbw: f32, avail: f32, e: &Edges) -> Option<f32> {
        self.width_of(id, size, cbw, avail, e, &mut |_| e.bp_h())
    }

    /// The same with what `auto` is in calculations.
    fn width_of(&mut self, id: BoxId, size: &Size, cbw: f32, avail: f32, e: &Edges, auto: &mut dyn FnMut(&mut Self) -> f32) -> Option<f32> {
        Some(match size {
            Size::Auto => return None,
            Size::Lp(l) => Self::to_border_box(self.style(id), unit(l.resolve(cbw)), e.box_h()),
            Size::Stretch => avail.max(e.bp_h()),
            Size::MinContent => self.content_widths(id, e, avail).0,
            Size::MaxContent => self.content_widths(id, e, avail).1,
            Size::FitContent => {
                let (min, max) = self.content_widths(id, e, avail);
                max.min(avail.max(min))
            }
            Size::Calc(c) => {
                let s = self.style(id);
                let outer = |w: f32| w - if s.border_box { 0.0 } else { e.box_h() };
                let inner = match &c.basis {
                    Basis::Any => 0.0,
                    Basis::Percent => cbw,
                    Basis::Of(Size::Lp(l)) => l.resolve(cbw).max(0.0),
                    Basis::Content => outer(self.own_intrinsic(id, e).1),
                    Basis::Of(Size::Auto) => outer(auto(self)),
                    Basis::Of(z) => outer(self.width_of(id, z, cbw, avail, e, auto)?),
                };
                Self::to_border_box(s, c.made.sized(inner, cbw), e.box_h())
            }
        })
    }

    /// The widths of the content, whatever the properties say.
    fn own_intrinsic(&mut self, id: BoxId, e: &Edges) -> (f32, f32) {
        let s = self.style(id);
        let without = self.edges(id, 0.0);
        let (min, max) = if s.width == Size::Auto && s.min_width == Size::Auto && s.max_width == Size::Auto {
            self.intrinsic(id)
        } else {
            self.widths_by_ratio(id, &without)
        };
        // Percentages of the padding are known now.
        let more = e.bp_h() - without.bp_h();
        (min + more, max + more)
    }

    /// The widths of the content, or those that the aspect ratio makes of the
    /// height.
    pub(crate) fn widths_by_ratio(&mut self, id: BoxId, e: &Edges) -> (f32, f32) {
        let b = self.tree.get(id);
        let (lo, hi) = self.content_intrinsic(id);
        let s: &ComputedStyle = &b.style;
        let Some(r) = s.aspect_ratio.filter(|_| !matches!(b.kind, BoxKind::Replaced(_) | BoxKind::Table)) else { return (lo, hi) };
        match self.own_height(id, e) {
            Some(h) => {
                let w = width_by_ratio(s, h, r, e);
                let w = if s.min_width == Size::Auto && !s.is_scroll_container() { w.max(lo) } else { w };
                (w, w)
            }
            None => (self.limit_by_ratio(s, lo, r, self.basis, e), self.limit_by_ratio(s, hi.max(lo), r, self.basis, e)),
        }
    }

    /// The height that percentages of the children are of, for a box with the
    /// content height `ch`. In quirks mode they look past boxes whose height
    /// depends on their content.
    pub(crate) fn height_for_children(&self, id: BoxId, ch: Option<f32>, cbh: Option<f32>, e: &Edges) -> Option<f32> {
        let b = self.tree.get(id);
        let s = &b.style;
        // Boxes without an element are as if they were not there.
        let nameless = b.node.is_none() && b.of.is_none() && b.split.is_none() && s.height == Size::Auto;
        if ch.is_none() && nameless && matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer) && !s.display.is_table_part() {
            return cbh;
        }
        if ch.is_some() || !self.quirks || !matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer) || s.height != Size::Auto || s.aspect_ratio.is_some() {
            return ch;
        }
        if s.display.is_table_part() || s.is_out_of_flow() {
            return ch;
        }
        let top = b.node.is_some_and(|n| self.doc.is_html(n, "html") || self.doc.is_html(n, "body"));
        cbh.map(|h| if top { (h - e.margin_v() - e.bp_v()).max(0.0) } else { h })
    }

    fn clamp_width(&mut self, id: BoxId, mut w: f32, cbw: f32, avail: f32, e: &Edges) -> f32 {
        let s = self.style(id);
        if let Some(max) = self.resolve_width(id, &s.max_width, cbw, avail, e) {
            w = w.min(max);
        }
        if let Some(min) = self.resolve_width(id, &s.min_width, cbw, avail, e) {
            w = w.max(min);
        }
        w.max(e.bp_h())
    }

    /// Runs something that asks for widths of content, given the heights.
    fn given<T>(&mut self, basis: Option<f32>, forced: Option<f32>, f: impl FnOnce(&mut Self) -> T) -> T {
        let old = (std::mem::replace(&mut self.basis, basis), std::mem::replace(&mut self.forced, forced));
        let out = f(self);
        (self.basis, self.forced) = old;
        out
    }

    /// Used border-box width of a box under `c`.
    fn used_width(&mut self, id: BoxId, c: &Constraint, e: &Edges) -> f32 {
        self.given(c.cbh, c.height, |this| this.width_under(id, c, e))
    }
    fn width_under(&mut self, id: BoxId, c: &Constraint, e: &Edges) -> f32 {
        let s = self.style(id);
        let (avail, shrink) = match c.width {
            Width::Exact(w) => return w,
            Width::Fill => (c.cbw - e.margin_h(), false),
            Width::Shrink(a) => (a - e.margin_h(), true),
        };
        if self.is_orthogonal(id) {
            return self.measure(id, *c).w;
        }
        let mut auto = |this: &mut Self| {
            let from_ratio = s.aspect_ratio.and_then(|r| {
                let h = match c.height {
                    Some(h) => h,
                    None => this.clamp_height(id, height_of(s, &s.height, c.cbh, e, None)?, c.cbh, e),
                };
                Some(width_by_ratio(s, h, r, e))
            });
            let auto = match from_ratio {
                Some(w) if s.min_width == Size::Auto && !s.is_scroll_container() => w.max(this.content_intrinsic(id).0),
                Some(w) => w,
                // Tables and form controls do not stretch.
                None if shrink || this.tree.get(id).kind == BoxKind::Table || this.tree.get(id).fits_content => {
                    let (min, max) = this.own_intrinsic(id, e);
                    max.min(avail.max(min))
                }
                None => avail,
            };
            // Limits of the height are limits of the width too.
            match s.aspect_ratio.filter(|_| from_ratio.is_none()) {
                Some(r) => this.limit_by_ratio(s, auto, r, c.cbh, e),
                None => auto,
            }
        };
        let own = if c.auto_width { &Size::Auto } else { &s.width };
        let w = match self.width_of(id, own, c.cbw, avail, e, &mut auto) {
            Some(w) => w,
            None => auto(self),
        };
        let w = self.clamp_width(id, w, c.cbw, avail, e);
        if self.tree.get(id).kind == BoxKind::Table {
            // Tables never become narrower than their content.
            return w.max(self.intrinsic(id).0);
        }
        w
    }

    fn limit_by_ratio(&self, s: &ComputedStyle, mut w: f32, r: f32, cbh: Option<f32>, e: &Edges) -> f32 {
        if let Some(h) = height_of(s, &s.max_height, cbh, e, None) {
            w = w.min(width_by_ratio(s, h, r, e));
        }
        if let Some(h) = height_of(s, &s.min_height, cbh, e, None) {
            w = w.max(width_by_ratio(s, h, r, e));
        }
        w
    }

    /// Whether the height comes from the width by the aspect ratio.
    fn has_ratio_height(&self, id: BoxId, c: &Constraint, e: &Edges) -> bool {
        let s = self.style(id);
        c.height.is_none()
            && s.aspect_ratio.is_some()
            && (c.auto_height || !matches!(s.height, Size::Calc(_)) && height_of(s, &s.height, c.cbh, e, None).is_none())
    }

    /// The border-box height, if it does not depend on content.
    fn definite_height(&self, id: BoxId, c: &Constraint, e: &Edges, w: f32) -> Option<f32> {
        if c.height.is_some() {
            return c.height;
        }
        let s = self.style(id);
        let specified = if c.auto_height { None } else { height_of(s, &s.height, c.cbh, e, None) };
        let h = match specified {
            Some(h) => h,
            None if matches!(s.height, Size::Calc(_)) && !c.auto_height => return None,
            None => height_by_ratio(s, w, s.aspect_ratio?, e),
        };
        if c.unlimited {
            return Some(h);
        }
        Some(self.clamp_height(id, h, c.cbh, e))
    }

    fn clamp_height(&self, id: BoxId, h: f32, cbh: Option<f32>, e: &Edges) -> f32 {
        self.limit_height(id, h, cbh, e, None)
    }
    /// The same once the content is known.
    fn limit_height(&self, id: BoxId, mut h: f32, cbh: Option<f32>, e: &Edges, content: Option<f32>) -> f32 {
        let s = self.style(id);
        if let Some(max) = height_of(s, &s.max_height, cbh, e, content) {
            h = h.min(max);
        }
        // What is made of `auto` is made of nothing here.
        let content = if matches!(&s.min_height, Size::Calc(c) if c.is_auto()) { Some(e.bp_v()) } else { content };
        if let Some(min) = height_of(s, &s.min_height, cbh, e, content) {
            h = h.max(min);
        }
        h.max(e.bp_v())
    }

    /// Lays out a box that establishes its own formatting context.
    fn layout(&mut self, id: BoxId, c: Constraint) -> Fragment {
        let how = self.how(id, &c);
        if let Some(f) = how.as_ref().and_then(|h| self.again(h)) {
            return f;
        }
        let mut f = self.given(None, None, |this| this.layout_here(id, c));
        if let Some(h) = how {
            self.keep(h, &mut f, None);
        }
        f
    }
    fn layout_here(&mut self, id: BoxId, c: Constraint) -> Fragment {
        let stretch = self.stretch.take();
        if let Some(change) = self.change(id) {
            return self.layout_turned(id, change, c);
        }
        let b = self.tree.get(id);
        // Decorations do not propagate into atomic inlines, floats or
        // absolutely positioned boxes.
        let isolated = !self.tree.initials.contains_key(&id) && (b.style.display.is_inline_level() || b.style.is_floating() || b.style.is_out_of_flow());
        let saved = isolated.then(|| std::mem::take(&mut self.decorations));
        let depth = self.push_decoration(&b.style);
        let clamp = std::mem::replace(&mut self.clamp, b.style.line_clamp);
        let clamp_trim = std::mem::replace(&mut self.clamp_trim, b.style.line_clamp.is_some() && b.style.text_box_trim()[1]);
        let spans = std::mem::replace(&mut self.spans, false);
        let e = self.edges(id, c.cbw);
        let mut legend = None;
        let mut f = match &b.kind {
            BoxKind::Replaced(r) => self.layout_replaced(id, r, &c, &e),
            _ => 'made: {
                self.note_height(id, &c, &e);
                if let BoxKind::Math(kind) = b.kind {
                    break 'made self.layout_math(id, kind, &c, &e, stretch);
                }
                if self.is_math_token(id) {
                    if let Some(f) = self.layout_token(id, &c, &e, stretch) {
                        break 'made f;
                    }
                }
                let w = self.used_width(id, &c, &e);
                let h = self.definite_height(id, &c, &e, w);
                let cw = (w - e.bp_h()).max(0.0);
                let ch = h.map(|h| (h - e.bp_v()).max(0.0)).filter(|_| !c.loose);
                // A legend takes from a height that was given.
                let mut h = h;
                let mut ch = ch;
                if let Some(l) = b.legend {
                    let made = self.layout(l, Constraint::new(cw, ch, Width::Shrink(cw)));
                    let shift = (made.h + self.edges(l, cw).margin_v() - e.border[TOP]).max(0.0);
                    h = h.map(|h| (h - shift).max(e.bp_v()));
                    ch = ch.map(|h| (h - shift).max(0.0));
                    legend = Some((made, shift));
                }
                match b.kind {
                    BoxKind::Table => {
                        let least = height_of(&b.style, &b.style.min_height, c.cbh, &e, None).filter(|&h| h > e.bp_v() && !c.unlimited);
                        self.layout_table(id, w, h.or(least), &c, &e)
                    }
                    BoxKind::Flex | BoxKind::Grid => {
                        let made = |this: &mut Self, ch: Option<f32>| match b.kind {
                            BoxKind::Flex => this.flex_contents(id, cw, ch, &c, &e),
                            _ => this.grid_contents(id, cw, ch, &c, &e),
                        };
                        let (mut h, mut ch) = (h, ch);
                        // The ratio does not make it smaller than its content.
                        let s = self.style(id);
                        if let Some(least) = h.filter(|_| s.min_height == Size::Auto && !s.is_scroll_container() && !(s.flex_wrap != FlexWrap::Nowrap && matches!(s.flex_direction, FlexDirection::Column | FlexDirection::ColumnReverse)) && self.has_ratio_height(id, &c, &e)) {
                            // Children that take a part of the height know what the ratio makes.
                            let tree = self.tree;
                            let part = |c: &&BoxId| matches!(&tree.get(**c).style.height, Size::Lp(l) if l.has_pct());
                            let replaced = |c: &&BoxId| matches!(tree.get(**c).kind, BoxKind::Replaced(_));
                            let flows = || b.children.iter().filter(|c| !tree.get(**c).style.is_out_of_flow());
                            let by_part = match b.kind {
                                BoxKind::Flex => s.flex_wrap == FlexWrap::Nowrap && flows().any(|c| part(&c)),
                                _ => flows().next().is_some() && flows().all(|c| part(&c) && replaced(&c)),
                            };
                            let content = if by_part {
                                let k = made(self, ch);
                                let all = k.children.iter().filter(|f| !f.style.is_out_of_flow()).map(|f| f.h + f.margin[TOP] + f.margin[BOTTOM]);
                                let down = matches!(s.flex_direction, FlexDirection::Column | FlexDirection::ColumnReverse) && b.kind == BoxKind::Flex;
                                e.bp_v() + if down { all.sum::<f32>() } else { all.fold(0.0, f32::max) }
                            } else {
                                made(self, None).height + e.bp_v()
                            };
                            if content > least {
                                let more = self.limit_height(id, content, c.cbh, &e, Some(content));
                                (h, ch) = (Some(more), if by_part { ch } else { Some((more - e.bp_v()).max(0.0)) });
                            }
                        }
                        let k = made(self, ch);
                        self.finish(id, w, h, k, &c, &e)
                    }
                    _ => {
                        let ch = self.height_for_children(id, ch, c.cbh, &e);
                        let k = match columns::wanted(b) {
                            Some(want) => self.column_contents(id, cw, ch, want),
                            None => self.block_root_contents(id, cw, ch),
                        };
                        self.finish(id, w, h, k, &c, &e)
                    }
                }
            }
        };
        if let (Some(l), Some((made, shift))) = (b.legend, legend) {
            self.add_legend(l, made, shift, &mut f, &e);
        }
        self.decorations.truncate(depth);
        self.clamp = clamp;
        self.clamp_trim = clamp_trim;
        self.spans = spans;
        if let Some(s) = saved {
            self.decorations = s;
        }
        f.padding = e.padding;
        f.margin = e.margin;
        f.bars = bars_of(&b.style, &e);
        f
    }

    /// Places a legend over the top border of its fieldset, moving everything
    /// else down to make room (HTML Standard §15.3.13).
    fn add_legend(&mut self, legend: BoxId, mut l: Fragment, shift: f32, f: &mut Fragment, e: &Edges) {
        let cw = (f.w - e.bp_h()).max(0.0);
        let le = self.edges(legend, cw);
        let outer = l.h + le.margin_v();
        for c in &mut f.children {
            c.y += shift;
        }
        for p in &mut f.pending {
            p.y += shift;
        }
        f.first_baseline = f.first_baseline.map(|b| b + shift);
        f.last_baseline = f.last_baseline.map(|b| b + shift);
        f.h += shift;
        f.outside[TOP] = shift / 2.0;
        let free = cw - l.w - le.margin_h();
        l.x = e.bp(LEFT)
            + le.margin[LEFT]
            + {
                let s = self.style(legend);
                let rtl = f.style.text.rtl;
                let auto = [LEFT, RIGHT].map(|i| s.margin[i] == Size::Auto);
                let part = match (auto, s.justify_self.to) {
                    ([true, true], _) => 0.5,
                    ([true, false], _) => 1.0,
                    ([false, true], _) => 0.0,
                    (_, Align::Center) => 0.5,
                    (_, Align::Left) => 0.0,
                    (_, Align::Right) => 1.0,
                    (_, Align::End | Align::FlexEnd) => if rtl { 0.0 } else { 1.0 },
                    _ => if rtl { 1.0 } else { 0.0 },
                };
                if part > 0.0 && free < 0.0 && auto != [false; 2] { 0.0 } else { free * part }
            };
        l.y = le.margin[TOP] + ((e.border[TOP] - outer) / 2.0).max(0.0);
        let pending = l.take_pending();
        f.pending.extend(pending);
        f.children.insert(0, l);
    }

    /// The automatic content height of a form control.
    fn control_height(&mut self, s: &ComputedStyle, control: &ControlSize, content: f32) -> f32 {
        let line = self.line_height(s);
        match control {
            ControlSize::Text { .. } | ControlSize::Button | ControlSize::Field { .. } | ControlSize::Picker | ControlSize::Menu { .. } => content.max(line),
            ControlSize::Area { rows, .. } => rows * line,
            ControlSize::List { rows: 0.0 } => content,
            ControlSize::List { rows } => rows * (line + 2.0),
        }
    }

    /// The automatic content width of a form control.
    fn control_width(&mut self, id: BoxId, control: &ControlSize) -> f32 {
        let s = self.style(id);
        // Room for a scroll bar is kept, unless there is one already.
        let has = self.bars.size > 0.0 && self.tree.get(id).node.is_some_and(|n| self.bars.elements.get(&n).is_some_and(|b| b[0]));
        let list = matches!(control, ControlSize::List { .. });
        let bar = if s.is_scroll_container() && (list || s.overflow_y != Overflow::Hidden) && !has && s.scrollbar_width != ScrollbarWidth::None { 15.0 } else { 0.0 };
        let (average, max) = self.fonts.char_widths(&s.text);
        match control {
            ControlSize::Button => self.inline_intrinsic(id).1,
            // There is always room for the caret.
            ControlSize::Text { extra } => self.inline_intrinsic(id).1.max(1.0) + extra,
            ControlSize::Field { cols } => {
                // Chrome never uses less than the nearest whole pixel.
                let average = average.max(average.round());
                (cols * average + max - average).ceil()
            }
            ControlSize::Picker => self.inline_intrinsic(id).1 + 38.0,
            ControlSize::Area { cols, .. } => (cols * average).ceil() + bar,
            ControlSize::Menu { labels } => {
                labels.iter().map(|l| self.fonts.shape(l, &s.text).width).fold(0.0, f32::max).ceil()
            }
            ControlSize::List { .. } => self.block_intrinsic(id).1 + bar,
        }
    }

    /// Finds the size a box would have, without keeping its layout.
    fn measure(&mut self, id: BoxId, c: Constraint) -> Measured {
        let key = (id, c.key(), self.subgrid_key(id));
        if let Some(m) = self.measured.get(&key) {
            return *m;
        }
        if let Some(m) = self.last.and_then(|l| l.measured(&key)) {
            self.measured.insert(key, m);
            return m;
        }
        let f = self.layout(id, c);
        let m = Measured { w: f.w, h: f.h, first_baseline: f.first_baseline, last_baseline: f.last_baseline, side_baselines: f.side_baselines };
        self.measured.insert(key, m);
        m
    }

    /// The content-box height an auto-height container ends up with once its
    /// own `min-height` and `max-height` apply.
    fn clamped_content_height(&self, id: BoxId, h: f32, c: &Constraint, e: &Edges) -> f32 {
        if let Some(h) = c.height {
            return (h - e.bp_v()).max(0.0);
        }
        self.clamp_height(id, h + e.bp_v(), c.cbh, e) - e.bp_v()
    }

    fn push_decoration(&mut self, s: &ComputedStyle) -> usize {
        let depth = self.decorations.len();
        let d = self.decoration(s);
        self.decorations.extend(d);
        depth
    }

    /// Builds the fragment for a box from its laid out contents.
    fn finish(
        &mut self,
        id: BoxId,
        w: f32,
        definite_h: Option<f32>,
        mut c: Contents,
        cx: &Constraint,
        e: &Edges,
    ) -> Fragment {
        let b = self.tree.get(id);
        let natural = c.height;
        if let Some(control) = &b.control {
            c.height = self.control_height(&b.style, control, c.height);
        }
        if b.marker.is_some() && !b.style.text.list_style_inside && c.first_baseline.is_none() {
            // The marker needs a line where there is none.
            c.height = c.height.max(self.line_height(&b.style));
        }
        if !b.style.raw.is_empty() {
            let contained = b.style.containment();
            if contained.height {
                c.height = b.style.contained_size(false);
                if matches!(b.control.as_deref(), Some(ControlSize::Menu { .. } | ControlSize::Picker)) && !b.style.has_contained_size(false) {
                    c.height = c.height.max(self.line_height(&b.style));
                }
                if let Some(ControlSize::List { rows }) = b.control.as_deref().filter(|_| c.height == 0.0) {
                    c.height = rows * (self.line_height(&b.style) + 2.0);
                }
                if b.kind == BoxKind::Grid && c.height == 0.0 {
                    c.height = self.empty_grid(id).1;
                }
            }
            if contained.layout && !b.style.display.is_table_part() {
                (c.first_baseline, c.last_baseline) = (None, None);
            }
        }
        let s: &ComputedStyle = &b.style;
        let content = c.height + e.bp_v();
        let grows = definite_h.is_some() && s.min_height == Size::Auto && !s.is_scroll_container() && !cx.unlimited && self.has_ratio_height(id, cx, e);
        let h = match definite_h {
            Some(h) if cx.unlimited => h,
            None if cx.unlimited => {
                let given = if cx.auto_height { None } else { height_of(s, &s.height, cx.cbh, e, Some(content)) };
                given.unwrap_or(content)
            }
            // The ratio does not make it smaller than its content.
            Some(h) if grows && content > h => self.limit_height(id, content, cx.cbh, e, Some(content)),
            Some(h) if cx.height.is_some() || !s.max_height.is_content() && !s.min_height.is_content() => h,
            Some(h) => self.limit_height(id, h, cx.cbh, e, Some(content)),
            None => {
                let given = if cx.auto_height { None } else { height_of(s, &s.height, cx.cbh, e, Some(content)) };
                self.limit_height(id, given.unwrap_or(content), cx.cbh, e, Some(content))
            }
        };
        if b.marker.is_some() {
            self.add_marker(id, &mut c, w - e.bp_h(), e);
        }
        let mut dy = e.bp(TOP);
        let high = if matches!(b.kind, BoxKind::BlockContainer) && b.control.is_none() { natural } else { c.height };
        let free = h - e.bp_v() - high;
        let blocks = matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer) && (b.node.is_some() || b.of.is_some());
        if let Some(shift) = align::content_shift(s.align_content, free).filter(|_| blocks && s.display != Display::TableCell) {
            dy += shift;
        } else if b.center_content || matches!(b.of, Some((_, PseudoElement::ScrollButton(_)))) {
            // What is too tall for a text field sticks out on both sides.
            dy += if matches!(b.control.as_deref(), Some(ControlSize::Field { .. })) { free / 2.0 } else { (free / 2.0).max(0.0) };
        }
        let dx = e.bp(LEFT);
        for k in &mut c.children {
            k.x += dx;
            k.y += dy;
        }
        if b.split.is_some() {
            // These are for the element that this is a part of.
            let fixed = |p: &Pending| self.style(p.id).position == Position::Fixed;
            for p in c.pending.iter_mut().filter(|p| !fixed(p)) {
                p.within.get_or_insert(id);
            }
        } else if b.node.is_some() || b.of.is_some() {
            self.resolve_pieces(&mut c, w - e.bp_h(), true);
        }
        let mut f = Fragment::of(b, w, h);
        f.children = c.children;
        f.first_baseline = c.first_baseline.map(|b| b + dy);
        f.last_baseline = c.last_baseline.map(|b| b + dy);
        f.lines = c.lines.map(|mut l| {
            l.iter_mut().for_each(|y| *y += dy);
            l
        });
        if s.is_scroll_container() && !b.center_content {
            // Content that is scrolled away does not count.
            let within = |b: f32| b.clamp(0.0, h);
            (f.first_baseline, f.last_baseline) = (f.first_baseline.map(within), f.last_baseline.map(within));
            if matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer) && s.raw("baseline-source").is_none() && !self.is_item(b) {
                f.last_baseline = Some(h + e.margin[BOTTOM]);
            }
        }
        f.nested = c.nested.map(|mut n| {
            n.corner = (dx, dy);
            n
        });
        f.padding = e.padding;
        f.bars = bars_of(&b.style, e);
        f.tracks = c.tracks;
        f.columns = Some(c.columns).filter(|l| !l.is_empty()).map(|l| l.into_iter().map(|[x, y, w, h]| [x + dx, y + dy, w, h]).collect());
        if s.is_scroll_container() {
            let blocks = matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer).then_some(natural + dy);
            f.flow = flow_area(&f, blocks, true, w - e.bp_h(), Some(h - e.bp_v()));
        } else if f.lines.is_some() || f.columns.is_some() {
            f.flow = flow_area(&f, Some(natural + dy), false, w - e.bp_h(), Some(h - e.bp_v()));
        }
        let area = |a: [f32; 4]| [a[0] + dx, a[1] + dy, a[2] + dx, a[3] + dy];
        f.pending = c.pending.into_iter().map(|p| Pending { x: p.x + dx, y: p.y + dy, area: p.area.map(area), ..p }).collect();
        if b.split.is_none() && (b.style.is_positioned() || b.style.holds_fixed()) {
            self.resolve_pending(&mut f, e);
        }
        f
    }

    /// What boxes in a fragment can be placed by.
    fn anchors_in(&self, f: &Fragment, into: Turn) -> anchor::Anchors {
        let mut out = anchor::Anchors::new(into);
        for c in &f.children {
            self.add_anchors(&mut out, c);
        }
        out
    }
    fn add_anchors(&self, to: &mut anchor::Anchors, f: &Fragment) {
        let wanted = |f: &Fragment| f.node.is_some_and(|n| self.origins.contains(&n));
        to.add(f, &wanted, self.bars);
    }

    /// Places the boxes that are positioned in a row or a group of rows.
    fn settle_part(&mut self, f: &mut Fragment) {
        if f.style.is_positioned() || f.style.holds_fixed() {
            self.resolve_pending(f, &Edges::default());
        }
    }

    /// Positions pending absolute boxes against this fragment's padding box.
    fn resolve_pending(&mut self, f: &mut Fragment, e: &Edges) {
        let transformed = f.style.holds_fixed();
        let (keep, mut mine): (Vec<_>, Vec<_>) = std::mem::take(&mut f.pending)
            .into_iter()
            .partition(|p| self.style(p.id).position == Position::Fixed && !transformed);
        f.pending = keep;
        // Text from right to left can have changed their order.
        mine.sort_by_key(|p| (self.tree.get(p.id).order, p.id));
        let (bl, bt) = (e.border[LEFT] + e.bars[LEFT], e.border[TOP] + e.bars[TOP]);
        let (cbw, cbh) = (f.w - bl - e.border[RIGHT] - e.bars[RIGHT], f.h - bt - e.border[BOTTOM] - e.bars[BOTTOM]);
        let rtl = f.style.text.rtl;
        let mut anchors = None;
        let scrollable = f.style.is_scroll_container().then(|| scrollable_area(f, [bl, bt, bl + cbw, bt + cbh]));
        // Fixed ones may be in others that are placed here.
        let mut mine = std::collections::VecDeque::from(mine);
        while let Some(p) = mine.pop_front() {
            let edges = [bl, bt, bl + cbw, bt + cbh];
            let area = p.area.unwrap_or(edges);
            let [l, t, r, b]: [f32; 4] = std::array::from_fn(|i| if area[i].is_finite() { area[i] } else { edges[i] });
            if anchor::is_anchored(self.style(p.id)) {
                if anchors.is_none() {
                    sticky::stick_inside(f, f.style.turn.inverse(), &self.bars.scrolls);
                }
                let anchors = anchors.get_or_insert_with(|| self.anchors_in(f, f.style.turn.inverse()));
                let mut scene = anchor::Scene { anchors, around: [l, t, r, b], rtl, page: None };
                if let Some(all) = scrollable.filter(|_| area.iter().any(|v| !v.is_finite()) || p.area.is_none()).filter(|_| self.has_anchor(p.id, &scene)) {
                    scene.around = std::array::from_fn(|i| if p.area.is_some_and(|a| a[i].is_finite()) { area[i] } else { all[i] });
                }
                let a = self.layout_anchored(p, &scene);
                self.add_anchors(anchors, &a);
                let inner = f.adopt(a);
                if transformed { mine.extend(inner) } else { f.pending.extend(inner) }
                continue;
            }
            let mut a = self.layout_absolute(Pending { x: p.x - l, y: p.y - t, ..p }, (r - l).max(0.0), (b - t).max(0.0), rtl);
            a.x += l;
            a.y += t;
            a.area = p.area.map(|_| Box::new([t - bt, bl + cbw - r, bt + cbh - b, l - bl]));
            if let Some(all) = &mut anchors {
                self.add_anchors(all, &a);
            }
            let inner = f.adopt(a);
            if transformed { mine.extend(inner) } else { f.pending.extend(inner) }
        }
    }

    /// Lays out an absolutely positioned box (CSS 2 §10.3.7, §10.6.4).
    /// `rtl` is about the text of the containing block.
    fn layout_absolute(&mut self, p: Pending, cbw: f32, cbh: f32, rtl: bool) -> Fragment {
        let s = self.style(p.id);
        let e = self.edges(p.id, cbw);
        let side = |i: usize, basis: f32| definite(&s.inset[i], Some(basis));
        let (mut l, mut r) = (side(LEFT, cbw), side(RIGHT, cbw));
        let (t, mut b) = (side(TOP, cbh), side(BOTTOM, cbh));
        // Insets that leave less than nothing give way at the end.
        if let (Some(from), Some(to)) = (l, r) {
            if from + to > cbw {
                if rtl { l = Some(cbw - to) } else { r = Some(cbw - from) }
            }
        }
        if let (Some(from), Some(to)) = (t, b) {
            b = Some(to.min(cbh - from));
        }
        // Tables are as large as their content too, unless they are told to fill
        // the space.
        let (inner, swap) = self.change(p.id).map_or((p.id, false), |c| (c.0, c.1.swap));
        let is_table = self.tree.get(inner).kind == BoxKind::Table;
        let whole = is_table || matches!(self.tree.get(p.id).kind, BoxKind::Replaced(_));
        let [replaced, replaced_high] = [s.justify_self, s.align_self].map(|a| whole && a.to != Align::Stretch);

        let around = self.tree.get(p.id).node.and_then(|n| self.bars.anchored.get(&n)).copied();
        if let Some(a) = around.filter(|_| s.inset.iter().all(|i| *i == Size::Auto)) {
            return self.layout_picker(p.id, a, cbw, cbh);
        }

        // There is as much room as it can take where it is without going past an edge.
        let room = |at: f32, spot: Option<align::Spot>, cb: f32, rtl: bool| {
            let at = |len: f32| at + spot.map_or(0.0, |z| z.offset(len, rtl));
            let (from, part) = (at(0.0), (at(0.0) - at(1.0)).clamp(0.0, 1.0));
            let before = if part > 0.0 { from / part } else { f32::INFINITY };
            let after = if part < 1.0 { (cb - from) / (1.0 - part) } else { f32::INFINITY };
            before.min(after).max(0.0)
        };
        let wide = if l.is_none() && r.is_none() { room(p.x, p.spot.map(|z| z[0]), cbw, s.text.rtl) } else { cbw - l.unwrap_or(0.0) - r.unwrap_or(0.0) };
        let mut e = e;
        if [&s.height, &s.min_height, &s.max_height].iter().any(|z| matches!(z, Size::Stretch | Size::Calc(_))) || swap && (t.is_some() || b.is_some()) {
            let high = if t.is_none() && b.is_none() { room(p.y, p.spot.map(|z| z[1]), cbh, false) } else { cbh - t.unwrap_or(0.0) - b.unwrap_or(0.0) };
            self.reach = Some((p.id, high - cbh));
            e.shared += high - cbh;
        }
        let mut c = Constraint::new(cbw, Some(cbh), Width::Shrink(cbw));
        // With an aspect ratio one side follows from the other: the height
        // from the width, unless only the height is given.
        let free_height = height_of(s, &s.height, Some(cbh), &e, None).is_none();
        let high = t.is_some() && b.is_some() && s.align_self.to == Align::Stretch;
        let fills = |a: Alignment| align::fills(a) && (a.to == Align::Stretch || s.aspect_ratio.is_none() || free_height && !high);
        let limited = |this: &Self, w: f32| match s.aspect_ratio.filter(|_| free_height) {
            Some(r) => this.limit_by_ratio(s, w, r, Some(cbh), &e),
            None => w,
        };
        match (l, r) {
            (Some(l), Some(r)) if s.width == Size::Auto && !replaced && !fills(s.justify_self) => c.width = Width::Shrink((cbw - l - r).max(0.0)),
            (Some(l), Some(r)) if s.width == Size::Auto && !replaced => {
                let avail = cbw - l - r;
                let w = limited(self, avail - e.margin_h());
                c.width = Width::Exact(self.clamp_width(p.id, w, cbw, avail, &e));
            }
            (None, None) => c.width = Width::Shrink(wide),
            _ => c.width = Width::Shrink((cbw - l.or(r).unwrap_or(0.0)).max(0.0)),
        }
        if s.width == Size::Stretch {
            c.width = Width::Exact(self.clamp_width(p.id, wide - e.margin_h(), cbw, wide, &e));
        }
        if s.height == Size::Stretch {
            c.height = Some(self.clamp_height(p.id, cbh + e.shared - e.margin_v(), Some(cbh), &e));
        }
        if let (Some(l), Some(r), Size::Calc(z), false) = (l, r, &s.width, replaced) {
            if z.is_auto() {
                let avail = cbw - l - r;
                let w = self.width_of(p.id, &s.width, cbw, avail, &e, &mut |_| avail - e.margin_h()).unwrap_or(avail);
                c.width = Width::Exact(self.clamp_width(p.id, w, cbw, avail, &e));
            }
        }
        if let (Some(t), Some(b), Size::Calc(z), false) = (t, b, &s.height, replaced_high) {
            if z.is_auto() {
                let h = height_of(s, &s.height, Some(cbh), &e, Some(cbh - t - b - e.margin_v()));
                c.height = h.map(|h| self.clamp_height(p.id, h, Some(cbh), &e));
            }
        }
        let by_width = s.aspect_ratio.is_some() && s.align_self.to != Align::Stretch && (s.width != Size::Auto || matches!(c.width, Width::Exact(_)));
        if let (Some(t), Some(b), Size::Auto, false, true) = (t, b, &s.height, replaced_high, align::fills(s.align_self) && !by_width) {
            c.height = Some(self.clamp_height(p.id, cbh - t - b - e.margin_v(), Some(cbh), &e));
        }
        if is_table {
            // They are not smaller than what is in them.
            let least = self.content_intrinsic(inner).0;
            match (&mut c.width, &mut c.height) {
                (Width::Exact(w), _) if !swap => *w = w.max(least),
                (_, Some(h)) if swap => *h = h.max(least),
                _ => {}
            }
            if let Some(h) = c.height.filter(|_| !swap) {
                c.height = Some(self.measure(p.id, Constraint { height: None, ..c }).h.max(h));
            }
            if let (Width::Exact(w), true) = (c.width, swap) {
                c.width = Width::Exact(self.measure(p.id, Constraint { width: Width::Shrink(w), ..c }).w.max(w));
            }
        }
        let mut f = self.layout(p.id, c);

        // What does not fit between the insets stays within the edges of
        // these and of the block around it as far as it can.
        let kept = |at: f32, [a, z]: [f32; 2], cb: f32, len: f32, m: [usize; 2], to: Alignment, course: align::Course| {
            let whole = len + e.margin[m[0]] + e.margin[m[1]];
            if whole <= cb - a - z || to.safe == Some(false) || align::fills(to) || m.iter().any(|&m| s.margin[m] == Size::Auto) {
                return at;
            }
            let (from, end) = (a.min(0.0), (cb - z).max(cb) - whole);
            let outer = at - e.margin[m[0]];
            let outer = if end >= from { outer.clamp(from, end) } else if course.is_flipped() { end } else { from };
            outer + e.margin[m[0]]
        };
        let place = |start: Option<f32>, end: Option<f32>, cb: f32, len: f32, m: [usize; 2], stat: f32, to: Alignment, course: align::Course, spot: Option<align::Spot>| {
            let auto = [s.margin[m[0]] == Size::Auto, s.margin[m[1]] == Size::Auto];
            match (start, end) {
                (Some(a), Some(z)) => {
                    let free = cb - a - z - len - e.margin[m[0]] - e.margin[m[1]];
                    let at = a + e.margin[m[0]]
                        + match auto {
                            // What is too wide sticks out at the end.
                            [true, true] if free < 0.0 && m[0] == LEFT => if rtl { free } else { 0.0 },
                            [true, true] => free / 2.0,
                            [true, false] => free,
                            [false, true] => 0.0,
                            // Text from right to left starts at the right.
                            _ if course.is_flipped() => free - course.offset(to, s.text.rtl, free),
                            _ => course.offset(to, s.text.rtl, free),
                        };
                    kept(at, [a, z], cb, len, m, to, course)
                }
                (Some(a), None) => a + e.margin[m[0]],
                (None, Some(z)) => cb - z - e.margin[m[1]] - len,
                (None, None) => stat + e.margin[m[0]] + spot.map_or(0.0, |z| z.offset(len + e.margin[m[0]] + e.margin[m[1]], s.text.rtl)),
            }
        };
        f.x = place(l, r, cbw, f.w, [LEFT, RIGHT], p.x, s.justify_self, align::Course { reversed: false, across: Some(rtl) }, p.spot.map(|z| z[0]));
        f.y = place(t, b, cbh, f.h, [TOP, BOTTOM], p.y, s.align_self, align::Course::default(), p.spot.map(|z| z[1]));
        // Automatic margins take what is left.
        for (from, to, cb, len, [a, z]) in [(l, r, cbw, f.w, [LEFT, RIGHT]), (t, b, cbh, f.h, [TOP, BOTTOM])] {
            let (Some(from), Some(to)) = (from, to) else { continue };
            let free = cb - from - to - len - e.margin[a] - e.margin[z];
            match [a, z].map(|m| s.margin[m] == Size::Auto) {
                [true, true] if free < 0.0 && a == LEFT => f.margin[if rtl { a } else { z }] = free,
                [true, true] => (f.margin[a], f.margin[z]) = (free / 2.0, free / 2.0),
                [true, false] => f.margin[a] = free,
                [false, true] => f.margin[z] = free,
                _ => {}
            }
        }
        f
    }

    /// Lays out a picker next to its select, below it if there is room: what
    /// `position-area` and the rest say in the style sheet of the engine.
    fn layout_picker(&mut self, id: BoxId, [x0, y0, x1, y1]: [f32; 4], cbw: f32, cbh: f32) -> Fragment {
        let s = self.style(id);
        let e = self.edges(id, cbw);
        let mut c = Constraint::new(cbw, Some(cbh), Width::Shrink(cbw));
        let mut f = self.layout(id, c);
        if s.min_width == Size::Auto && s.width == Size::Auto && f.w < x1 - x0 {
            c.width = Width::Exact(x1 - x0);
            f = self.layout(id, c);
        }
        let (below, above) = ((cbh - y1 - e.margin_v()).max(0.0), (y0 - e.margin_v()).max(0.0));
        let down = f.h <= below || below >= above;
        let room = if down { below } else { above };
        if f.h > room && s.height == Size::Auto && s.max_height == Size::Auto && room > 0.0 {
            c.height = Some(room);
            f = self.layout(id, c);
        }
        f.y = if down { y1 + e.margin[TOP] } else { y0 - e.margin[BOTTOM] - f.h };
        let right = x0 + e.margin_h() + f.w;
        f.x = if right > cbw && x1 - e.margin_h() - f.w >= 0.0 { x1 - e.margin[RIGHT] - f.w } else { x0 + e.margin[LEFT] };
        f
    }

    // ---- replaced elements --------------------------------------------

    /// The ratio of an image, if it has one but no size.
    fn filling(&self, id: BoxId, r: &Replaced) -> Option<f32> {
        let b = self.tree.get(id);
        let contained = if b.style.raw.is_empty() { Default::default() } else { b.style.containment() };
        let o = self.outline(r).filter(|o| o.fills && !contained.width)?;
        Some(b.frame.size((o.ratio?, 1.0))).map(|z| z.0 / z.1)
    }
    fn outline(&self, r: &Replaced) -> Option<Outline> {
        match r {
            Replaced::Image { url, .. } => self.images.get(url),
            Replaced::Frame { key } => self.images.get(&key.replace("canvas:", "frame:")),
            _ => None,
        }
    }
    /// Whether an image has a size without a ratio.
    fn is_loose(&self, r: &Replaced) -> bool {
        matches!(r, Replaced::Image { .. } | Replaced::Frame { .. }) && self.outline(r).is_none_or(|o| o.ratio.is_none())
    }
    /// Natural size and aspect ratio of replaced content.
    fn natural_size(&self, id: BoxId, r: &Replaced) -> (Option<(f32, f32)>, bool) {
        let turn = self.tree.get(id).frame;
        let s = &self.tree.get(id).style;
        let contained = if s.raw.is_empty() { Default::default() } else { s.containment() };
        if contained.width && contained.height {
            return (Some((s.contained_size(true), s.contained_size(false))), true);
        }
        let (size, loaded) = match r {
            Replaced::Image { url, .. } => match self.images.get(url) {
                Some(_) if self.tree.get(id).is_marker && self.is_loose(r) => {
                    let w = bullet(s.text.font_size * 0.9);
                    (Some((w, w)), true)
                }
                Some(o) if o.swapped && is_plain(s) => (Some((o.size.1, o.size.0)), true),
                Some(o) => (Some(o.size), true),
                None if self.tree.get(id).is_marker && &**url == boxes::PAINTED => {
                    let w = bullet(s.text.font_size * 0.9);
                    (Some((w, w)), true)
                }
                None if &**url == boxes::PAINTED => (Some((0.0, 0.0)), true),
                None => (None, false),
            },
            // The default object size, for content without a natural one.
            Replaced::Frame { .. } => (Some(self.outline(r).map_or((300.0, 150.0), |o| o.size)), true),
            // Drawings have been turned already.
            Replaced::Svg { view, size } => (drawing(*view, *size).0, true),
            Replaced::Canvas { size, .. } => (Some(*size), true),
            Replaced::Video { key, poster } => {
                let size = self.images.get(key).or_else(|| self.images.get(poster).filter(|_| !poster.is_empty())).map(|o| o.size);
                (Some(size.unwrap_or((300.0, 150.0))), size.is_some())
            }
        };
        let whole = matches!(r, Replaced::Frame { .. } | Replaced::Svg { .. }) || self.is_loose(r);
        let size = size.map(|z| if whole || !loaded { z } else { s.view_box(z).map_or(z, |v| (v[2], v[3])) });
        let mut size = size.map(|z| turn.size((z.0 * s.zoom, z.1 * s.zoom)));
        if contained.width {
            size = size.map(|z| (s.contained_size(true), z.1));
        }
        if contained.height {
            size = size.map(|z| (z.0, s.contained_size(false)));
        }
        (size, loaded)
    }

    fn layout_replaced(&mut self, id: BoxId, r: &Replaced, c: &Constraint, e: &Edges) -> Fragment {
        self.given(c.cbh, c.height, |this| this.layout_replaced_here(id, r, c, e))
    }
    fn layout_replaced_here(&mut self, id: BoxId, r: &Replaced, c: &Constraint, e: &Edges) -> Fragment {
        let b = self.tree.get(id);
        let s: &ComputedStyle = &b.style;
        let (natural, loaded) = self.natural_size(id, r);
        // A missing image with alternative text renders as that text.
        if let (Replaced::Image { alt, .. }, false) = (r, loaded) {
            if !alt.is_empty() && s.width == Size::Auto && s.height == Size::Auto {
                return self.layout_alt_text(id, alt, c, e);
            }
        }
        let said = self.alt_size(id, r, loaded, e);
        let natural = said.or(natural);
        let drawn = if let Replaced::Svg { view, size } = r { drawing(*view, *size).1.map(|r| b.frame.size((r, 1.0))).map(|z| z.0 / z.1) } else { None };
        let svg_ratio = match r {
            Replaced::Svg { size: (None, None), .. } => drawn,
            Replaced::Svg { .. } => None,
            _ => self.filling(id, r),
        };
        let is_image = matches!(r, Replaced::Image { .. } | Replaced::Canvas { .. } | Replaced::Video { .. } | Replaced::Frame { .. }) && !self.is_loose(r);
        let own = svg_ratio.or(drawn).or_else(|| natural.filter(|n| is_image && loaded && n.0 > 0.0 && n.1 > 0.0).map(|n| n.0 / n.1));
        // The attributes of a canvas say what its ratio is, whatever is in it.
        let kept = |s: &ComputedStyle| s.raw.is_empty() || !s.containment().width && !s.containment().height;
        let own = match r {
            Replaced::Canvas { size, .. } if !kept(s) && s.containment().width => Some(b.frame.size(*size)).filter(|z| z.0 > 0.0 && z.1 > 0.0).map(|z| z.0 / z.1),
            _ => own.filter(|_| kept(s)),
        };
        let ratio = if s.aspect_auto { own.or(s.aspect_ratio) } else { s.aspect_ratio.or(own) };
        let to_h = |w: f32, r: f32| height_by_ratio(s, w + e.bp_h(), r, e) - e.bp_v();
        let to_w = |h: f32, r: f32| width_by_ratio(s, h + e.bp_v(), r, e) - e.bp_h();
        let avail = match c.width {
            Width::Shrink(a) => a,
            _ => c.cbw,
        } - e.margin_h();
        let css_w = match c.width {
            Width::Exact(w) => Some(w),
            _ => match &s.width {
                Size::Lp(_) | Size::Stretch | Size::Calc(_) => {
                    self.width_of(id, &s.width, c.cbw, avail, e, &mut |this| this.replaced_natural_width(id, r, e) + e.bp_h())
                }
                _ => None,
            },
        }
        .map(|w| w - e.bp_h());
        let (nw, nh) = natural.unwrap_or((0.0, 0.0));
        let own_h = match (css_w, ratio) {
            (Some(w), Some(r)) => to_h(w, r),
            _ => nh,
        };
        let content = Some(own_h + e.bp_v());
        let css_h = c.height.or_else(|| height_of(s, &s.height, c.cbh, e, content.filter(|_| matches!(s.height, Size::Calc(_))))).map(|h| h - e.bp_v());
        let (mut w, mut h) = match (css_w, css_h, ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) => (w, to_h(w, r)),
            (Some(w), None, None) => (w, nh),
            (None, Some(h), Some(r)) => (to_w(h, r), h),
            (None, Some(h), None) => (nw, h),
            // A ratio without a size fills the available width.
            (None, None, Some(r)) if svg_ratio.is_some() => {
                let w = if avail < 1e6 { (avail - e.bp_h()).max(0.0) } else { 300.0 };
                (w, to_h(w, r))
            }
            (None, None, Some(r)) if ratio != own => (nw, to_h(nw, r)),
            (None, None, _) => (nw, nh),
        };
        let forced_w = matches!(c.width, Width::Exact(_));
        if let (None, None, Some(r), false) = (css_w, css_h, ratio, forced_w) {
            let mut wide = |w: f32| self.clamp_width(id, w, c.cbw, avail, e) - e.bp_h();
            let widths = [wide(0.0), wide(f32::INFINITY)];
            let heights = [0.0, f32::INFINITY].map(|h| self.limit_height(id, h, c.cbh, e, content) - e.bp_v());
            (w, h) = keep_ratio((w, h), widths, heights, |h| to_w(h, r), |w| to_h(w, r));
        }
        if !forced_w {
            let clamped = self.clamp_width(id, w + e.bp_h(), c.cbw, avail, e) - e.bp_h();
            if clamped != w && css_h.is_none() {
                if let Some(r) = ratio {
                    h = to_h(clamped, r);
                }
            }
            w = clamped;
        }
        if c.height.is_none() {
            let clamped = self.limit_height(id, h + e.bp_v(), c.cbh, e, content) - e.bp_v();
            if clamped != h && css_w.is_none() && !forced_w {
                if let Some(r) = ratio {
                    w = to_w(clamped, r);
                }
            }
            h = clamped;
        }
        let mut f = Fragment::of(b, w + e.bp_h(), h + e.bp_v());
        f.kind = FragmentKind::Replaced(r.clone());
        if let Replaced::Video { .. } = r {
            let kids = b.children.clone();
            f.children = kids.into_iter().map(|k| self.layout_cues(k, (w, h), (e.bp(LEFT), e.bp(TOP)))).collect();
        }
        if let Replaced::Svg { view, .. } = r {
            let kids = b.children.clone();
            let own = b.frame.size((w, h));
            f.foreign = kids.into_iter().map(|k| self.layout_foreign(k, view.unwrap_or(own))).collect();
        }
        f
    }

    /// Lays out what lies above a video, which is as large as its contents.
    fn layout_cues(&mut self, id: BoxId, (w, h): (f32, f32), at: (f32, f32)) -> Fragment {
        let mut c = Constraint::new(w, Some(h), Width::Exact(w));
        c.height = Some(h);
        let mut f = self.layout(id, c);
        (f.x, f.y) = at;
        f
    }

    /// Lays out the contents of a `foreignObject` element. Its place is
    /// relative to the units around it.
    fn layout_foreign(&mut self, id: BoxId, view: (f32, f32)) -> Fragment {
        let s = &self.tree.get(id).style;
        let at = |name: &str, basis: f32| {
            let v = s.raw(name).and_then(|v| rustium_css::values::Cursor::new(v, Default::default()).lp());
            v.map_or(0.0, |l| l.resolve(basis))
        };
        let (x, y) = (at("x", view.0), at("y", view.1));
        let side = |v: &Size, basis: f32| if let Size::Lp(l) = v { l.resolve(basis).max(0.0) } else { 0.0 };
        let (w, h) = (side(&s.width, view.0), side(&s.height, view.1));
        let mut c = Constraint::new(w, Some(h), Width::Exact(w));
        c.height = Some(h);
        let mut f = self.layout(id, c);
        (f.x, f.y) = (x, y);
        f
    }

    /// How large the text is that stands for a missing image.
    fn alt_size(&mut self, id: BoxId, r: &Replaced, loaded: bool, e: &Edges) -> Option<(f32, f32)> {
        let Replaced::Image { alt, .. } = r else { return None };
        if loaded || alt.is_empty() {
            return None;
        }
        let f = self.layout_alt_text(id, alt, &Constraint::new(0.0, None, Width::Shrink(f32::MAX)), e);
        Some((f.w - e.bp_h(), f.h - e.bp_v()))
    }

    fn layout_alt_text(&mut self, id: BoxId, alt: &str, c: &Constraint, e: &Edges) -> Fragment {
        let b = self.tree.get(id);
        let m = self.fonts.metrics(&b.style.text);
        let shaped = self.fonts.shape_line(alt, &b.style.text);
        let avail = match c.width {
            Width::Exact(w) => w - e.bp_h(),
            Width::Shrink(a) => a,
            Width::Fill => c.cbw,
        };
        let h = m.ascent + m.descent;
        let mut f = Fragment::of(b, shaped.width.min(avail) + e.bp_h(), h + e.bp_v());
        let mut t = Fragment::of(b, shaped.width, h);
        (t.x, t.y) = (e.bp(LEFT), e.bp(TOP));
        t.kind = FragmentKind::Text(TextRun {
            ink: shaped.width,
            rtl: b.style.text.rtl,
            glyphs: (&shaped.glyphs[..]).into(),
            font_size: b.style.text.font_size,
            baseline: m.ascent,
            decorations: Vec::new(),
            marks: None,
        });
        f.children.push(t);
        f.last_baseline = Some(e.bp(TOP) + m.ascent);
        f
    }

    // ---- intrinsic sizes ----------------------------------------------

    /// Minimum and maximum content widths, as border-box sizes.
    fn intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let b = self.tree.get(id);
        let heights = Some((self.basis, self.forced));
        if let Some(i) = b.intrinsic.get().filter(|i| i.heights == heights || i.heights.is_none() && self.forced.is_none()) {
            self.asked |= i.heights.is_some();
            return i.widths;
        }
        let before = std::mem::replace(&mut self.asked, false);
        let widths = self.find_intrinsic(id);
        b.intrinsic.set(Some(Intrinsic { widths, heights: heights.filter(|_| self.asked) }));
        self.asked |= before;
        widths
    }

    /// The border-box height that the box has whatever its content.
    fn own_height(&mut self, id: BoxId, e: &Edges) -> Option<f32> {
        let s = self.style(id);
        if self.forced.is_some() {
            self.asked = true;
            return self.forced;
        }
        if s.display == Display::TableCell && !matches!(&s.height, Size::Lp(l) if !l.has_pct()) {
            return None;
        }
        let relative = |z: &Size| match z {
            Size::Lp(l) => l.has_pct(),
            Size::Stretch | Size::Calc(_) => true,
            _ => false,
        };
        self.asked |= [&s.height, &s.min_height, &s.max_height].into_iter().any(relative);
        let content = match &self.tree.get(id).kind {
            BoxKind::Replaced(r) if !matches!((&s.min_height, &s.max_height), (Size::Auto, Size::Auto)) => self.natural_size(id, r).0.map(|n| n.1 + e.bp_v()),
            _ => None,
        };
        height_of(s, &s.height, self.basis, e, None).map(|h| self.limit_height(id, h, self.basis, e, content))
    }

    /// Whether a drawing only has a ratio, so that it fills the space there is.
    fn is_bare(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        let BoxKind::Replaced(r) = &b.kind else { return false };
        let ratio = match r {
            Replaced::Svg { view, size: (None, None) } => view.is_some(),
            _ => self.filling(id, r).is_some(),
        };
        ratio && b.style.height == Size::Auto && !b.style.containment().width
    }

    /// The widths of the content where `avail` is the room for it.
    fn content_widths(&mut self, id: BoxId, e: &Edges, avail: f32) -> (f32, f32) {
        if avail < 1e6 && self.is_bare(id) {
            let b = self.tree.get(id);
            let BoxKind::Replaced(r) = &b.kind else { unreachable!() };
            let ratio = match r {
                Replaced::Svg { view, size } => drawing(*view, *size).1.map(|r| b.frame.size((r, 1.0))).map(|z| z.0 / z.1),
                _ => self.filling(id, r),
            };
            let mut w = avail.max(0.0);
            if let Some(r) = ratio.filter(|r| *r > 0.0) {
                w = match self.own_height(id, e) {
                    Some(h) => width_by_ratio(&b.style, h, r, e),
                    None => self.limit_by_ratio(&b.style, w, r, self.basis, e),
                };
            }
            return (w, w);
        }
        self.own_intrinsic(id, e)
    }

    fn is_compressible(&self, id: BoxId) -> bool {
        let b = self.tree.get(self.change(id).map_or(id, |c| c.0));
        matches!(b.kind, BoxKind::Replaced(_)) || b.control.as_deref().is_some_and(|c| !matches!(c, ControlSize::Button))
    }

    fn find_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let b = self.tree.get(id);
        // Percentages have no basis here, so they contribute nothing.
        let e = self.edges(id, 0.0);
        let s: &ComputedStyle = &b.style;
        let fixed = |z: &Size| match z {
            Size::Lp(l) if !l.has_pct() => Some(Self::to_border_box(s, unit(l.resolve(0.0)), e.box_h())),
            _ => None,
        };
        // Sizes made of that of the content, for both of its widths.
        fn made(s: &ComputedStyle, z: &Size, e: &Edges, (lo, hi): (f32, f32), auto: (f32, f32)) -> Option<(f32, f32)> {
            Some(match z {
                Size::Auto => return None,
                Size::Lp(l) if l.has_pct() => return None,
                Size::Lp(l) => {
                    let w = Layouter::to_border_box(s, unit(l.resolve(0.0)), e.box_h());
                    (w, w)
                }
                Size::MinContent => (lo, lo),
                Size::MaxContent => (hi, hi),
                Size::FitContent | Size::Stretch => (lo, hi),
                Size::Calc(c) => {
                    let from = match &c.basis {
                        Basis::Any | Basis::Percent => (0.0, 0.0),
                        Basis::Content => (hi, hi),
                        Basis::Of(z) => made(s, z, e, (lo, hi), auto).unwrap_or(auto),
                    };
                    let of = |w: f32| {
                        let inner = w - if s.border_box { 0.0 } else { e.box_h() };
                        Layouter::to_border_box(s, c.made.sized(inner, 0.0), e.box_h())
                    };
                    (of(from.0), of(from.1))
                }
            })
        }
        let words = |z: &Size| z.is_content() || matches!(z, Size::Calc(_));
        let content = if [&s.width, &s.min_width, &s.max_width].into_iter().any(words) { self.widths_by_ratio(id, &e) } else { (0.0, 0.0) };
        let (mut min, mut max) = match fixed(&s.width) {
            Some(w) if b.kind != BoxKind::Table => (w, w),
            None if words(&s.width) => made(s, &s.width, &e, content, content).unwrap_or(content),
            w => {
                let (lo, hi) = self.widths_by_ratio(id, &e);
                (lo.max(w.unwrap_or(0.0)), hi.max(lo).max(w.unwrap_or(0.0)))
            }
        };
        if let Some(m) = made(s, &s.max_width, &e, content, content).filter(|_| s.max_width != Size::Stretch) {
            (min, max) = (min.min(m.0), max.min(m.1));
        }
        // Replaced elements and text fields limited by a percentage can shrink
        // to nothing (CSS Sizing 3 §5.2.2).
        let compressible = self.is_compressible(id);
        let pct = |z: &Size| matches!(z, Size::Lp(l) if l.has_pct());
        if compressible && (pct(&s.width) || pct(&s.max_width)) {
            min = 0.0;
        }
        if let Some(m) = made(s, &s.min_width, &e, content, (e.bp_h(), e.bp_h())).filter(|_| s.min_width != Size::Stretch) {
            (min, max) = (min.max(m.0), max.max(m.1));
        }
        if b.kind == BoxKind::Table {
            // No limit makes them smaller than their cells.
            let least = self.content_intrinsic(id).0;
            (min, max) = (min.max(least), max.max(least));
        }
        (min, max)
    }

    /// Border-box widths from content alone, ignoring the width properties.
    fn content_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let b = self.tree.get(id);
        let heights = Some((self.basis, self.forced));
        if let Some(i) = b.inner.get().filter(|i| i.heights == heights || i.heights.is_none() && self.forced.is_none()) {
            self.asked |= i.heights.is_some();
            return i.widths;
        }
        let before = std::mem::replace(&mut self.asked, false);
        let widths = self.find_content_intrinsic(id);
        b.inner.set(Some(Intrinsic { widths, heights: heights.filter(|_| self.asked) }));
        self.asked |= before;
        widths
    }
    fn find_content_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let b = self.tree.get(id);
        if matches!(b.kind, BoxKind::Replaced(_) | BoxKind::Turned(_)) {
            return self.widths_inside(id);
        }
        let e = self.edges(id, 0.0);
        let before = std::mem::replace(&mut self.asked, false);
        // Boxes without an element are as if they were not there.
        let through = b.node.is_none() && b.of.is_none() && b.style.height == Size::Auto && self.forced.is_none()
            && matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer);
        let basis = match b.kind {
            _ if through => self.basis,
            BoxKind::Table => None,
            _ => {
                let own = self.own_height(id, &e).map(|h| (h - e.bp_v()).max(0.0));
                let passed = self.height_for_children(id, own, self.basis, &e);
                self.asked |= passed != own;
                passed
            }
        };
        let own = std::mem::replace(&mut self.asked, false);
        let out = self.given(basis, None, |this| this.widths_inside(id));
        self.asked = before || own || through && self.asked;
        out
    }

    fn widths_inside(&mut self, id: BoxId) -> (f32, f32) {
        let b = self.tree.get(id);
        let e = self.edges(id, 0.0);
        if let Some(control) = &b.control {
            let empty = !matches!(**control, ControlSize::Text { .. } | ControlSize::Field { .. } | ControlSize::Area { .. }) && !b.style.raw.is_empty() && b.style.containment().width;
            let w = if empty { b.style.contained_size(true) } else { self.control_width(id, control) } + e.bp_h();
            return (w, w);
        }
        let (mut lo, mut hi) = match &b.kind {
            _ if b.style.containment().width => {
                let given = b.style.contained_size(true);
                let w = if b.kind == BoxKind::Grid && given == 0.0 { self.empty_grid(id).0 } else { given };
                (w, w)
            }
            BoxKind::Replaced(r) => {
                let full = self.replaced_natural_width(id, r, &e);
                (full, full)
            }
            BoxKind::Math(_) => {
                let w = self.math_intrinsic(id);
                (w, w)
            }
            _ if self.is_math_token(id) => {
                let w = self.math_intrinsic(id);
                (w, w)
            }
            BoxKind::BlockContainer => self.block_intrinsic(id),
            BoxKind::Flex => self.flex_intrinsic(id),
            BoxKind::Grid => self.grid_intrinsic(id),
            BoxKind::Table => self.table_intrinsic(id),
            BoxKind::Turned(_) => {
                let change = self.change(id).expect("it was just seen");
                return self.turned_intrinsic(change);
            }
            _ => self.inline_intrinsic(id),
        };
        if let Some(want) = columns::wanted(b).filter(|_| !b.style.containment().width || b.style.contained_size(true) == 0.0) {
            (lo, hi) = want.intrinsic(&b.style, lo, hi);
            for &c in b.children.iter().filter(|_| b.kind == BoxKind::BlockContainer && !b.style.containment().width) {
                if columns::is_spanner(self.style(c)) {
                    let (a, b) = self.outer_intrinsic(c);
                    (lo, hi) = (lo.max(a), hi.max(b));
                }
            }
        }
        if let Some(l) = b.legend {
            let (a, b) = self.outer_intrinsic(l);
            (lo, hi) = (lo.max(a), hi.max(b));
        }
        (lo + e.bp_h(), hi.max(lo) + e.bp_h())
    }

    fn replaced_natural_width(&mut self, id: BoxId, r: &Replaced, e: &Edges) -> f32 {
        let s = self.style(id);
        let (natural, loaded) = self.natural_size(id, r);
        if let (Replaced::Image { alt, .. }, false) = (r, loaded) {
            if !alt.is_empty() && s.width == Size::Auto && s.height == Size::Auto {
                let c = Constraint::new(0.0, None, Width::Shrink(f32::MAX));
                return self.layout_alt_text(id, alt, &c, e).w - e.bp_h();
            }
        }
        let natural = self.alt_size(id, r, loaded, e).or(natural);
        let ratio = match r {
            Replaced::Svg { view, size } => drawing(*view, *size).1.map(|r| self.tree.get(id).frame.size((r, 1.0))).map(|z| z.0 / z.1),
            _ if self.is_loose(r) => None,
            _ => natural.filter(|n| loaded && n.1 > 0.0).map(|n| n.0 / n.1),
        };
        let ratio = ratio.filter(|_| s.raw.is_empty() || !s.containment().width && !s.containment().height);
        let used = if s.aspect_auto { ratio.or(s.aspect_ratio) } else { s.aspect_ratio.or(ratio) };
        match (self.own_height(id, e), used) {
            (Some(h), Some(r)) => width_by_ratio(s, h, r, e) - e.bp_h(),
            (None, Some(r)) => {
                let w = if self.is_bare(id) { 0.0 } else { natural.map_or(300.0, |n| n.0) } + e.bp_h();
                self.limit_by_ratio(s, w, r, self.basis, e) - e.bp_h()
            }
            _ => natural.map_or(if ratio.is_some() { 300.0 } else { 0.0 }, |n| n.0),
        }
    }

    /// Intrinsic sizes including margins.
    fn outer_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let m = self.edges(id, 0.0).margin_h();
        let (lo, hi) = self.intrinsic(id);
        (lo + m, hi + m)
    }
}

/// What a drawing says about its size and ratio.
fn drawing(view: Option<(f32, f32)>, size: (Option<f32>, Option<f32>)) -> (Option<(f32, f32)>, Option<f32>) {
    let ratio = match size {
        (Some(w), Some(h)) => (w > 0.0 && h > 0.0).then(|| w / h),
        _ => view.map(|v| v.0 / v.1),
    };
    let size = match (size, ratio) {
        ((None, None), Some(_)) => None,
        ((Some(w), None), Some(r)) => Some((w, w / r)),
        ((None, Some(h)), Some(r)) => Some((h * r, h)),
        ((w, h), _) => Some((w.unwrap_or(300.0), h.unwrap_or(150.0))),
    };
    (size, ratio)
}

/// Whether an aspect ratio is that of the border box.
/// A size within limits that keeps its ratio if it can (CSS 2 §10.4).
fn keep_ratio((w, h): (f32, f32), [min_w, max_w]: [f32; 2], [min_h, max_h]: [f32; 2], to_w: impl Fn(f32) -> f32, to_h: impl Fn(f32) -> f32) -> (f32, f32) {
    match (w > max_w, w < min_w, h > max_h, h < min_h) {
        (true, _, true, _) if max_w * h <= max_h * w => (max_w, to_h(max_w).max(min_h)),
        (true, _, true, _) => (to_w(max_h).max(min_w), max_h),
        (_, true, _, true) if min_w * h <= min_h * w => (to_w(min_h).min(max_w), min_h),
        (_, true, _, true) => (min_w, to_h(min_w).min(max_h)),
        (_, true, true, _) => (min_w, max_h),
        (true, _, _, true) => (max_w, min_h),
        (true, ..) => (max_w, to_h(max_w).max(min_h)),
        (_, true, ..) => (min_w, to_h(min_w).min(max_h)),
        (_, _, true, _) => (to_w(max_h).max(min_w), max_h),
        (.., true) => (to_w(min_h).min(max_w), min_h),
        _ => (w, h),
    }
}

fn is_ratio_of_border(s: &ComputedStyle) -> bool {
    s.border_box && !s.aspect_auto && s.aspect_ratio.is_some()
}
/// The border-box width that goes with a height, and the other way round.
fn width_by_ratio(s: &ComputedStyle, h: f32, r: f32, e: &Edges) -> f32 {
    if is_ratio_of_border(s) { unit(h * r).max(e.bp_h()) } else { unit((h - e.bp_v()).max(0.0) * r) + e.bp_h() }
}
fn height_by_ratio(s: &ComputedStyle, w: f32, r: f32, e: &Edges) -> f32 {
    if is_ratio_of_border(s) { unit(w / r).max(e.bp_v()) } else { unit((w - e.bp_h()).max(0.0) / r) + e.bp_v() }
}

/// The scroll bars in the page's own frame.
fn bars_of(s: &ComputedStyle, e: &Edges) -> [f32; 4] {
    s.turn.sides(&e.bars)
}

/// Resolves a gap, treating percentages of an unknown size as zero.
fn resolve_gap(g: &Lp, basis: Option<f32>) -> f32 {
    g.resolve(basis.unwrap_or(0.0)).max(0.0)
}

#[cfg(test)]
mod tests;

/// The size of markers that have none by themselves.
pub(crate) fn bullet(ascent: f32) -> f32 {
    (ascent.round() / 2.0).floor()
}
