//! Computed style. Inherited properties live in [`TextStyle`], which is shared
//! between elements until one of them changes it.

use crate::tokenizer::Token;
use crate::values::{Color, Lp, Size};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Contents,
    Inline,
    Block,
    InlineBlock,
    ListItem,
    FlowRoot,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    InlineTable,
    TableRow,
    TableHeaderGroup,
    TableRowGroup,
    TableFooterGroup,
    TableCell,
    TableCaption,
    TableColumn,
    TableColumnGroup,
    /// Text with annotations, on a line or as a block of its own.
    Ruby,
    BlockRuby,
    RubyText,
    /// Formulas, as a block or on a line.
    Math,
    InlineMath,
}

impl Display {
    pub fn is_inline_level(self) -> bool {
        matches!(
            self,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable | Display::InlineMath | Display::Ruby | Display::RubyText
        )
    }
    /// Whether its boxes are parts of lines that can break inside of them.
    pub fn is_inline_box(self) -> bool {
        matches!(self, Display::Inline | Display::Ruby)
    }
    pub fn is_table(self) -> bool {
        matches!(self, Display::Table | Display::InlineTable)
    }
    /// The parts of tables other than captions.
    pub fn is_table_part(self) -> bool {
        matches!(
            self,
            Display::TableRow
                | Display::TableHeaderGroup
                | Display::TableRowGroup
                | Display::TableFooterGroup
                | Display::TableCell
                | Display::TableColumn
                | Display::TableColumnGroup
        )
    }
    /// The display type of what is in text with annotations.
    pub fn inlinified(self) -> Display {
        match self {
            Display::Block | Display::FlowRoot | Display::ListItem => Display::InlineBlock,
            Display::Flex => Display::InlineFlex,
            Display::Grid => Display::InlineGrid,
            Display::Table => Display::InlineTable,
            Display::Math => Display::InlineMath,
            Display::BlockRuby => Display::Ruby,
            d => d,
        }
    }
    /// The display type of floats, absolutely positioned boxes and flex items.
    pub fn blockified(self) -> Display {
        match self {
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            Display::InlineMath | Display::Math => Display::Math,
            Display::Ruby | Display::BlockRuby => Display::BlockRuby,
            Display::None
            | Display::Contents
            | Display::Block
            | Display::ListItem
            | Display::FlowRoot
            | Display::Flex
            | Display::Grid
            | Display::Table => self,
            _ => Display::Block,
        }
    }
}

/// What there is at the end of a line that does not fit.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TextOverflow {
    #[default]
    Clip,
    Ellipsis,
    /// Other text in place of the dots.
    Text(Rc<str>),
}

macro_rules! keywords {
    ($($(#[$m:meta])* $name:ident { $($variant:ident = $kw:literal $(| $alt:literal)*),+ $(,)? })+) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn from_keyword(s: &str) -> Option<Self> {
                match s { $($kw $(| $alt)* => Some(Self::$variant),)+ _ => None }
            }
            pub fn keyword(self) -> &'static str {
                match self { $(Self::$variant => $kw,)+ }
            }
        }
    )+};
}

keywords! {
    Kerning { Auto = "auto", Normal = "normal", None = "none" }
    SmallCaps { None = "normal", Lower = "small-caps", All = "all-small-caps", Petite = "petite-caps", AllPetite = "all-petite-caps",
                Unicase = "unicase", Titling = "titling-caps" }
    Attachment { Scroll = "scroll", Fixed = "fixed", Local = "local" }
    Position { Static = "static", Relative = "relative", Absolute = "absolute", Fixed = "fixed",
               Sticky = "sticky" | "-webkit-sticky" }
    Float { None = "none", Left = "left", Right = "right", Start = "inline-start", End = "inline-end" }
    WritingMode { HorizontalTb = "horizontal-tb" | "lr" | "lr-tb" | "rl" | "rl-tb", VerticalRl = "vertical-rl" | "tb" | "tb-rl",
                  VerticalLr = "vertical-lr" | "tb-lr", SidewaysRl = "sideways-rl", SidewaysLr = "sideways-lr" }
    TextOrientation { Mixed = "mixed", Upright = "upright", Sideways = "sideways" | "sideways-right" }
    ScrollbarWidth { Auto = "auto", Thin = "thin", None = "none" }
    Clear { None = "none", Left = "left", Right = "right", Start = "inline-start", End = "inline-end", Both = "both" }
    Overflow { Visible = "visible", Hidden = "hidden", Clip = "clip", Scroll = "scroll", Auto = "auto" | "overlay" }
    BorderStyle { None = "none", Hidden = "hidden", Solid = "solid", Dashed = "dashed", Dotted = "dotted",
                  Double = "double", Groove = "groove", Ridge = "ridge", Inset = "inset", Outset = "outset" }
    TextAlign { Start = "start", Left = "left", Right = "right", End = "end", Center = "center", Justify = "justify",
                BlockCenter = "-webkit-center" | "-moz-center", BlockRight = "-webkit-right" }
    Case { None = "none", Uppercase = "uppercase", Lowercase = "lowercase", Capitalize = "capitalize" }
    WhiteSpace { Normal = "normal", Pre = "pre", Nowrap = "nowrap", PreWrap = "pre-wrap", PreLine = "pre-line",
                 BreakSpaces = "break-spaces", LinesNowrap = "preserve-breaks nowrap",
                 BreakSpacesNowrap = "break-spaces nowrap" }
    /// `text-wrap-style`.
    WrapStyle { Auto = "auto", Balance = "balance", Stable = "stable", Pretty = "pretty" }
    OverflowWrap { Normal = "normal", BreakWord = "break-word", Anywhere = "anywhere" }
    LineBreak { Auto = "auto", Loose = "loose", Normal = "normal", Strict = "strict", Anywhere = "anywhere" }
    Hyphens { None = "none", Manual = "manual", Auto = "auto" }
    WordBreak { Normal = "normal", BreakAll = "break-all", KeepAll = "keep-all", BreakWord = "break-word" }
    UnicodeBidi { Normal = "normal", Embed = "embed", Isolate = "isolate" | "-webkit-isolate",
                  Override = "bidi-override", IsolateOverride = "isolate-override", Plaintext = "plaintext" }
    FlexDirection { Row = "row", RowReverse = "row-reverse", Column = "column", ColumnReverse = "column-reverse" }
    FlexWrap { Nowrap = "nowrap", Wrap = "wrap", WrapReverse = "wrap-reverse", Balance = "balance",
               BalanceReverse = "wrap-reverse balance" }
    /// Shared by the `justify-*` and `align-*` properties.
    Align { Auto = "auto", Normal = "normal", Start = "start", End = "end", FlexStart = "flex-start", FlexEnd = "flex-end",
            FlowStart = "flow-start", FlowEnd = "flow-end",
            SelfStart = "self-start", SelfEnd = "self-end", Left = "left", Right = "right", Center = "center",
            Stretch = "stretch", Baseline = "baseline", LastBaseline = "last baseline", SpaceBetween = "space-between",
            SpaceAround = "space-around", SpaceEvenly = "space-evenly", AnchorCenter = "anchor-center" }
    ObjectFit { Fill = "fill", Contain = "contain", Cover = "cover", None = "none", ScaleDown = "scale-down" }
    /// How an image fills its area along one axis.
    Repeat { Repeat = "repeat", No = "no-repeat", Space = "space", Round = "round" }
    Cursor { Auto = "auto", Default = "default", Pointer = "pointer" | "hand", Text = "text", Move = "move",
             NotAllowed = "not-allowed", Wait = "wait", Crosshair = "crosshair", Grab = "grab" | "-webkit-grab",
             Grabbing = "grabbing" | "-webkit-grabbing", None = "none", ContextMenu = "context-menu", Help = "help",
             Progress = "progress", Cell = "cell", VerticalText = "vertical-text", Alias = "alias", Copy = "copy",
             NoDrop = "no-drop", E = "e-resize", N = "n-resize", Ne = "ne-resize", Nw = "nw-resize", S = "s-resize",
             Se = "se-resize", Sw = "sw-resize", W = "w-resize", Ew = "ew-resize", Ns = "ns-resize", Nesw = "nesw-resize",
             Nwse = "nwse-resize", Col = "col-resize", Row = "row-resize", AllScroll = "all-scroll",
             ZoomIn = "zoom-in" | "-webkit-zoom-in", ZoomOut = "zoom-out" | "-webkit-zoom-out" }
}

impl WhiteSpace {
    /// Its two halves: what happens to spaces, and whether lines stay whole.
    pub fn parts(self) -> (&'static str, bool) {
        match self {
            WhiteSpace::Normal => ("collapse", false),
            WhiteSpace::Nowrap => ("collapse", true),
            WhiteSpace::PreWrap => ("preserve", false),
            WhiteSpace::Pre => ("preserve", true),
            WhiteSpace::PreLine => ("preserve-breaks", false),
            WhiteSpace::LinesNowrap => ("preserve-breaks", true),
            WhiteSpace::BreakSpaces => ("break-spaces", false),
            WhiteSpace::BreakSpacesNowrap => ("break-spaces", true),
        }
    }
    pub fn of(collapse: &str, nowrap: bool) -> WhiteSpace {
        match (collapse, nowrap) {
            ("preserve" | "preserve-spaces", false) => WhiteSpace::PreWrap,
            ("preserve" | "preserve-spaces", true) => WhiteSpace::Pre,
            ("preserve-breaks", false) => WhiteSpace::PreLine,
            ("preserve-breaks", true) => WhiteSpace::LinesNowrap,
            ("break-spaces", false) => WhiteSpace::BreakSpaces,
            ("break-spaces", true) => WhiteSpace::BreakSpacesNowrap,
            (_, false) => WhiteSpace::Normal,
            (_, true) => WhiteSpace::Nowrap,
        }
    }
    /// Whether spaces and lines stay as they are.
    pub fn keeps_spaces(self) -> bool {
        matches!(self.parts().0, "preserve" | "break-spaces")
    }
    /// Whether only the ends of lines stay.
    pub fn keeps_lines(self) -> bool {
        self.parts().0 == "preserve-breaks"
    }
}

/// The value of an alignment property.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Alignment {
    pub to: Align,
    /// `safe` or `unsafe`.
    pub safe: Option<bool>,
    pub legacy: bool,
}

impl Alignment {
    pub const fn new(to: Align) -> Self {
        Alignment { to, safe: None, legacy: false }
    }
    /// The text of the computed value.
    pub fn computed(self) -> String {
        let to = match self.to {
            Align::FlexStart => Align::FlowStart,
            Align::FlexEnd => Align::FlowEnd,
            to => to,
        };
        Alignment { to, ..self }.text()
    }
    pub fn text(self) -> String {
        let front = match self.safe {
            _ if self.legacy && self.to == Align::Normal => return "legacy".into(),
            _ if self.legacy => "legacy ",
            Some(true) => "safe ",
            Some(false) => "unsafe ",
            None => "",
        };
        format!("{front}{}", self.to.keyword())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    DisclosureOpen,
    DisclosureClosed,
    /// A counter style, whether it is known or not.
    Named(Rc<str>),
    Symbols(Rc<crate::counter_style::CounterStyle>),
    /// Always the same marker.
    Text(Rc<str>),
}

impl ListStyle {
    pub fn name(&self) -> &str {
        match self {
            ListStyle::None => "none",
            ListStyle::Disc => "disc",
            ListStyle::Circle => "circle",
            ListStyle::Square => "square",
            ListStyle::DisclosureOpen => "disclosure-open",
            ListStyle::DisclosureClosed => "disclosure-closed",
            ListStyle::Named(n) => n,
            _ => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    /// The middle is at the baseline.
    BaselineMiddle,
    Sub,
    Super,
    Length(Lp),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Number(f32),
    Px(f32),
}

/// How far lines are moved in, and which.
#[derive(Clone, Debug, PartialEq)]
pub struct TextIndent {
    pub by: Lp,
    /// The other lines instead.
    pub hanging: bool,
    /// The lines after a forced break count as first ones, too.
    pub each_line: bool,
    /// Something of the block comes before these lines.
    pub later: bool,
}
impl Default for TextIndent {
    fn default() -> TextIndent {
        TextIndent { by: Lp::ZERO, hanging: false, each_line: false, later: false }
    }
}
impl TextIndent {
    /// Whether a line is moved in that begins its part of the block, that comes
    /// after a forced break, or neither.
    pub fn applies(&self, first: bool, forced: bool) -> bool {
        (first && (!self.later || self.each_line) || forced && self.each_line) != self.hanging
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DecorationLines {
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
}

impl DecorationLines {
    pub fn any(self) -> bool {
        self.underline || self.overline || self.line_through
    }
}

/// How the lines of a stroke meet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

/// Which parts of an element the pointer finds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerEvents {
    Auto,
    None,
    VisiblePainted,
    VisibleFill,
    VisibleStroke,
    Visible,
    Painted,
    Fill,
    Stroke,
    All,
    BoundingBox,
}

impl PointerEvents {
    pub const ALL: [(&'static str, PointerEvents); 11] = [
        ("auto", PointerEvents::Auto),
        ("none", PointerEvents::None),
        ("visiblepainted", PointerEvents::VisiblePainted),
        ("visiblefill", PointerEvents::VisibleFill),
        ("visiblestroke", PointerEvents::VisibleStroke),
        ("visible", PointerEvents::Visible),
        ("painted", PointerEvents::Painted),
        ("fill", PointerEvents::Fill),
        ("stroke", PointerEvents::Stroke),
        ("all", PointerEvents::All),
        ("bounding-box", PointerEvents::BoundingBox),
    ];
    /// Whether only what is painted counts.
    pub fn is_painted(self) -> bool {
        matches!(self, PointerEvents::Auto | PointerEvents::VisiblePainted | PointerEvents::Painted)
    }
    pub fn keyword(self) -> &'static str {
        Self::ALL.iter().find(|p| p.1 == self).map_or("auto", |p| p.0)
    }
}

/// The `fill` or `stroke` of an SVG shape.
#[derive(Clone, Debug, PartialEq)]
pub enum SvgPaint {
    None,
    /// `None` is `currentcolor`.
    Color(Option<Color>),
    /// A paint server such as a gradient, by address, and what to use if
    /// there is none.
    Url(Rc<str>, Option<Box<SvgPaint>>),
    /// The fill, or the stroke if set, of what a marker or `use` stands for.
    Context(bool),
}

/// Which built-in control an element looks like (`appearance`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    None,
    TextField,
    Button,
    Select,
    /// A list box: a `<select>` showing several rows.
    ListBox,
    Checkbox,
    Radio,
    Range,
    Progress,
    Meter,
    Color,
    /// `auto` on something that has no look of its own.
    Auto,
    /// `base-select`, which leaves everything to the style sheet.
    Base,
}

/// Where a font size came from. Sizes that trace back to a keyword are
/// smaller in monospace fonts, as in every major browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeOrigin {
    /// Index into the size keywords, `medium` being 3.
    Keyword(u8),
    /// Relative to a keyword size.
    Relative,
    Absolute,
}

impl SmallCaps {
    /// The features of fonts that are for it.
    pub fn features(self) -> &'static [&'static [u8; 4]] {
        match self {
            SmallCaps::None => &[],
            SmallCaps::Lower => &[b"smcp"],
            SmallCaps::All => &[b"smcp", b"c2sc"],
            SmallCaps::Petite => &[b"pcap"],
            SmallCaps::AllPetite => &[b"pcap", b"c2pc"],
            SmallCaps::Unicase => &[b"unic"],
            SmallCaps::Titling => &[b"titl"],
        }
    }
}

/// `text-transform`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextTransform {
    pub case: Case,
    pub full_width: bool,
    pub full_size_kana: bool,
    /// `math-auto`.
    pub math: bool,
}

impl Default for TextTransform {
    fn default() -> Self {
        TextTransform { case: Case::None, full_width: false, full_size_kana: false, math: false }
    }
}

impl TextTransform {
    pub fn keyword(self) -> String {
        let case = Some(self.case.keyword()).filter(|_| self.case != Case::None);
        let mut l: Vec<&str> = case.into_iter().collect();
        l.extend(self.full_width.then_some("full-width"));
        l.extend(self.full_size_kana.then_some("full-size-kana"));
        l.extend(self.math.then_some("math-auto"));
        if l.is_empty() { "none".into() } else { l.join(" ") }
    }
}

/// Languages with their own rules for capitals, from `lang`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Casing {
    #[default]
    Other,
    Turkic,
    Lithuanian,
    Greek,
    Dutch,
    Armenian,
}

impl Casing {
    pub fn from_tag(tag: &str) -> Casing {
        match tag.trim().to_ascii_lowercase().split(['-', '_']).next().unwrap_or("") {
            "tr" | "az" | "crh" | "tt" | "ba" => Casing::Turkic,
            "lt" => Casing::Lithuanian,
            "el" => Casing::Greek,
            "nl" => Casing::Dutch,
            "hy" => Casing::Armenian,
            _ => Casing::Other,
        }
    }
}

/// Languages whose readers expect other default fonts, from `lang`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    Other,
    Japanese,
    Korean,
    SimplifiedChinese,
    TraditionalChinese,
    Arabic,
    Urdu,
    Devanagari,
    /// Greek and languages in the Cyrillic script.
    Greek,
    Mongolian,
}

/// What the tag of a language says about how it is written.
pub fn tongue(tag: &str) -> (Locale, Casing, [u8; 2]) {
    let code = tag.trim().split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    (Locale::from_tag(tag), Casing::from_tag(tag), <[u8; 2]>::try_from(code.as_bytes()).unwrap_or(*b"  "))
}

/// Quotation marks and those inside of them, as the CLDR has them.
pub const QUOTATIONS: [[&str; 4]; 20] = [
    ["\u{201c}", "\u{201d}", "\u{2018}", "\u{2019}"],
    ["\u{ab}", "\u{bb}", "\u{2039}", "\u{203a}"],
    ["\u{ab}", "\u{bb}", "\u{ab}", "\u{bb}"],
    ["\u{ab}", "\u{bb}", "\u{201c}", "\u{201d}"],
    ["\u{ab}", "\u{bb}", "\u{201e}", "\u{201c}"],
    ["\u{ab}", "\u{bb}", "\u{2018}", "\u{2019}"],
    ["\u{201e}", "\u{201c}", "\u{201a}", "\u{2018}"],
    ["\u{201e}", "\u{201d}", "\u{ab}", "\u{bb}"],
    ["\u{201e}", "\u{201d}", "\u{bb}", "\u{ab}"],
    ["\u{201e}", "\u{201d}", "\u{201a}", "\u{2019}"],
    ["\u{201e}", "\u{201d}", "\u{2018}", "\u{2019}"],
    ["\u{201e}", "\u{201d}", "\u{2019}", "\u{2019}"],
    ["\u{201e}", "\u{201c}", "\u{ab}", "\u{bb}"],
    ["\u{201e}", "\u{201c}", "\u{201e}", "\u{201c}"],
    ["\u{201e}", "\u{201c}", "\u{2019}", "\u{2018}"],
    ["\u{201d}", "\u{201d}", "\u{2019}", "\u{2019}"],
    ["\u{201d}", "\u{201c}", "\u{2019}", "\u{2018}"],
    ["\u{300c}", "\u{300d}", "\u{300e}", "\u{300f}"],
    ["\u{2018}", "\u{2019}", "\u{2018}", "\u{2019}"],
    ["\u{2018}", "\u{2019}", "\u{201c}", "\u{201d}"],
];

/// Which of these are used with a language.
pub fn quotation(tag: &str) -> u8 {
    let tag = tag.trim().to_ascii_lowercase();
    let mut parts = tag.split(['-', '_']);
    let language = parts.next().unwrap_or("");
    let has = |p: &str| tag.split(['-', '_']).skip(1).any(|t| t == p);
    match language {
        "fr" if has("ch") => 1,
        "am" | "fa" | "rm" | "gsw" => 1,
        "fr" | "hy" => 2,
        "es" if parts.next().is_some_and(|r| r != "es") => 0,
        "pt" if !has("pt") => 0,
        "it" | "es" | "pt" | "ca" | "el" | "sq" | "br" | "bm" => 3,
        "ru" | "uk" | "be" | "ky" => 4,
        "nb" | "nn" | "no" => 5,
        "de" | "cs" | "sk" | "sl" | "is" | "hsb" | "dsb" | "lb" | "bg" => 6,
        "pl" | "ro" => 7,
        "hu" => 8,
        "hr" => 9,
        "bs" => 10,
        "sr" => 11,
        "et" => 12,
        "lt" => 13,
        "mk" => 14,
        "he" | "iw" | "fi" | "sv" => 15,
        "ar" => 16,
        "ja" | "yue" => 17,
        "zh" if has("hant") || !has("hans") && (has("tw") || has("hk") || has("mo")) => 17,
        "nl" => 18,
        "cy" | "ia" => 19,
        _ => 0,
    }
}

impl Locale {
    pub fn from_tag(tag: &str) -> Locale {
        let tag = tag.trim().to_ascii_lowercase();
        let mut parts = tag.split(['-', '_']);
        let language = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        for part in &rest {
            match *part {
                "hans" => return Locale::SimplifiedChinese,
                "hant" => return Locale::TraditionalChinese,
                "jpan" | "kana" | "hira" | "hrkt" => return Locale::Japanese,
                "kore" | "hang" => return Locale::Korean,
                "arab" => return Locale::Arabic,
                "deva" => return Locale::Devanagari,
                "cyrl" | "grek" => return Locale::Greek,
                "latn" => return Locale::Other,
                _ => {}
            }
        }
        match language {
            "ja" => Locale::Japanese,
            "ko" => Locale::Korean,
            "zh" if rest.iter().any(|r| matches!(*r, "tw" | "hk" | "mo")) => Locale::TraditionalChinese,
            "yue" | "nan" | "hak" | "lzh" => Locale::TraditionalChinese,
            "zh" | "wuu" | "gan" | "hsn" | "cdo" | "cjy" => Locale::SimplifiedChinese,
            "ur" => Locale::Urdu,
            "ar" | "fa" | "ckb" | "arz" | "ps" | "sd" | "ug" | "syr" => Locale::Arabic,
            "hi" | "mr" | "ne" | "sa" | "mai" | "bho" => Locale::Devanagari,
            "mn" if !rest.contains(&"cyrl") => Locale::Mongolian,
            "el" | "ru" | "uk" | "bg" | "sr" | "mk" | "be" | "mn" | "kk" | "ky" | "tg" | "tt" | "ba" | "cv" => Locale::Greek,
            _ => Locale::Other,
        }
    }
}

/// The rarely used font properties.
#[derive(Clone, Debug, PartialEq)]
pub struct FontOptions {
    pub small_caps: SmallCaps,
    /// `font-width`, as a percentage.
    pub stretch: f32,
    pub kerning: Kerning,
    /// OpenType features that the other `font-variant` properties set.
    pub variants: Vec<([u8; 4], u32)>,
    /// `font-feature-settings`.
    pub features: Vec<([u8; 4], u32)>,
    /// `font-variation-settings`.
    pub variations: Vec<([u8; 4], f32)>,
}

impl Default for FontOptions {
    fn default() -> Self {
        FontOptions {
            small_caps: SmallCaps::None,
            stretch: 100.0,
            kerning: Kerning::Auto,
            variants: Vec::new(),
            features: Vec::new(),
            variations: Vec::new(),
        }
    }
}

// Lets references to the same object count as equal without a look at it.
impl Eq for TextStyle {}

/// Inherited properties.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub color: Color,
    pub font_family: Rc<[Rc<str>]>,
    pub font_size: f32,
    pub size_origin: SizeOrigin,
    pub font_weight: f32,
    pub italic: bool,
    pub font_options: Rc<FontOptions>,
    pub locale: Locale,
    pub casing: Casing,
    /// The code of the language, from `lang`.
    pub language: [u8; 2],
    /// Which of the known kinds of quotation marks that language has.
    pub quotation: u8,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub text_indent: TextIndent,
    pub text_transform: TextTransform,
    pub white_space: WhiteSpace,
    pub overflow_wrap: OverflowWrap,
    pub word_break: WordBreak,
    pub line_break: LineBreak,
    pub hyphens: Hyphens,
    /// `text-wrap-style`.
    pub wrap_style: WrapStyle,
    /// As a number of spaces, or a length if the second part is set.
    pub tab_size: (f32, bool),
    pub rtl: bool,
    pub writing_mode: WritingMode,
    pub text_orientation: TextOrientation,
    /// What is added to letters and to spaces, where percentages are of the
    /// font size.
    pub letter_spacing: Lp,
    pub word_spacing: Lp,
    pub shadow: Rc<[Shadow]>,
    /// Pairs of quotation marks by nesting depth. `None` is `auto`.
    pub quotes: Option<Rc<[(Rc<str>, Rc<str>)]>>,
    /// The used colour scheme.
    pub dark: bool,
    pub list_style_type: ListStyle,
    pub list_style_inside: bool,
    pub visible: bool,
    /// `visibility: collapse`, which is not visible either.
    pub collapsed: bool,
    pub cursor: Cursor,
    pub pointer_events: PointerEvents,
    /// `user-select: none`.
    pub no_select: bool,
    pub border_collapse: bool,
    pub border_spacing: (f32, f32),
    pub caption_bottom: bool,
    pub fill: SvgPaint,
    pub stroke: SvgPaint,
    pub stroke_width: f32,
    /// The part of the width that is relative to the viewport.
    pub stroke_part: f32,
    pub fill_opacity: f32,
    pub stroke_opacity: f32,
    pub fill_even_odd: bool,
    pub stroke_round_cap: bool,
    pub stroke_square_cap: bool,
    pub stroke_join: LineJoin,
    pub accent_color: Option<Color>,
    /// Thumb and track.
    pub scrollbar_color: Option<(Color, Color)>,
    pub vars: Rc<crate::fast::Vars>,
    /// The types of custom properties, the same for a whole document.
    pub registry: Rc<crate::register::Registry>,
    /// Properties that inherit and have no field here.
    pub raw: crate::raw::Raw,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    pub color: Color,
    /// Position as (px, fraction), if given.
    pub at: Option<(f32, f32)>,
}

/// How far a radial gradient reaches.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Extent {
    ClosestSide,
    ClosestCorner,
    FarthestSide,
    #[default]
    FarthestCorner,
    /// The radii.
    Size(Lp, Lp),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    None,
    Url(Rc<str>),
    Gradient(Rc<crate::gradient::Gradient>),
    /// What a script draws (CSS Painting API).
    Paint(Rc<PaintCall>),
    /// One that is written in another way than it is drawn.
    Told(Rc<ToldImage>),
    /// Two that lie on each other, always inside of `Told`.
    Fade(Rc<Fade>),
}

/// `-webkit-cross-fade()`, and what there is while an image becomes another.
#[derive(Clone, Debug, PartialEq)]
pub struct Fade {
    pub from: Image,
    pub to: Image,
    /// How much is seen of the second one.
    pub part: f32,
}

/// `image-set()` or `image()`.
#[derive(Clone, Debug, PartialEq)]
pub struct ToldImage {
    pub shown: Image,
    /// How many of its pixels are one of the page.
    pub density: f32,
    pub text: String,
}

impl Image {
    /// The image to draw.
    pub fn shown(&self) -> &Image {
        if let Image::Told(t) = self { &t.shown } else { self }
    }
    /// The addresses of all pictures in it.
    pub fn urls<'a>(&'a self, out: &mut Vec<&'a Rc<str>>) {
        match self.shown() {
            Image::Url(u) => out.push(u),
            Image::Fade(f) => [&f.from, &f.to].into_iter().for_each(|i| i.urls(out)),
            _ => {}
        }
    }
    pub fn density(&self) -> f32 {
        if let Image::Told(t) = self { t.density } else { 1.0 }
    }
}

/// `paint(name, arguments…)`.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintCall {
    pub name: Rc<str>,
    pub arguments: Vec<Vec<crate::tokenizer::Token>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BgSize {
    Cover,
    Contain,
    Explicit(Size, Size),
}

/// `background-origin`, `background-clip` and their mask counterparts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxArea {
    Border,
    Padding,
    Content,
    Text,
    /// What the border covers, alone or with the text.
    Edge,
    EdgeText,
    /// The boxes of SVG, and no clipping at all, which only masks have.
    Fill,
    Stroke,
    View,
    None,
}

/// The image layers of a background or mask. Lists shorter than `image`
/// repeat; empty ones stand for the initial value.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FillLayers {
    pub image: Rc<[Image]>,
    pub position: Rc<[(Lp, Lp)]>,
    pub size: Rc<[BgSize]>,
    pub repeat: Rc<[(Repeat, Repeat)]>,
    pub origin: Rc<[BoxArea]>,
    pub clip: Rc<[BoxArea]>,
    pub fixed: Rc<[Attachment]>,
}

impl FillLayers {
    pub fn has_image(&self) -> bool {
        self.image.iter().any(|i| *i != Image::None)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Option<Color>,
    pub inset: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Track {
    Size(Size),
    Fr(f32),
    MinMax(Size, Box<Track>),
    /// `fit-content()`.
    Fit(Lp),
}

/// How often `repeat()` repeats.
#[derive(Clone, Debug, PartialEq)]
pub enum Times {
    Count(u32),
    Fill,
    Fit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrackItem {
    Track(Track),
    Repeat(Times, Rc<[TrackItem]>),
    /// The names of the line between two tracks.
    Names(Rc<[Rc<str>]>),
    /// Comes first in the list, with only names after it.
    Subgrid,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GridLine {
    Auto,
    /// A line by number, among all or those with the name.
    Line(i32, Option<Rc<str>>),
    Span(u32, Option<Rc<str>>),
    Name(Rc<str>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Transform {
    Translate(Lp, Lp),
    Scale(f32, f32),
    Rotate(f32),
    SkewX(f64),
    SkewY(f64),
    Skew(f64, f64),
    /// The functions that are about one axis.
    TranslateOn(u8, Lp),
    ScaleOn(u8, f32),
    RotateOn(u8, f32),
    Matrix([f32; 6]),
    /// The functions that leave the plane. Angles are in degrees.
    Translate3(Lp, Lp, f32),
    Scale3([f32; 3]),
    /// An axis and the angle around it.
    Rotate3([f32; 4]),
    Matrix3([f32; 16]),
    /// The distance of the viewer; `None` is infinitely far.
    Perspective(Option<f32>),
    /// Part of the way from one list to another that does not fit it.
    Mix(Rc<[Transform]>, Rc<[Transform]>, f32),
    /// Two lists taken apart, whose parts are added.
    Sum(Rc<[Transform]>, Rc<[Transform]>),
}

impl Transform {
    /// The function for all axes that does the same.
    pub fn plain(&self) -> Transform {
        let on = |a: u8, b: usize| a as usize == b;
        match self {
            Transform::TranslateOn(0, x) => Transform::Translate(x.clone(), Lp::ZERO),
            Transform::TranslateOn(1, y) => Transform::Translate(Lp::ZERO, y.clone()),
            Transform::TranslateOn(_, z) => Transform::Translate3(Lp::ZERO, Lp::ZERO, z.resolve(0.0)),
            Transform::ScaleOn(0, x) => Transform::Scale(*x, 1.0),
            Transform::ScaleOn(1, y) => Transform::Scale(1.0, *y),
            Transform::ScaleOn(_, z) => Transform::Scale3([1.0, 1.0, *z]),
            Transform::RotateOn(k, a) => Transform::Rotate3(std::array::from_fn(|i| if i == 3 { *a } else { on(*k, i) as u8 as f32 })),
            t => t.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ContentItem {
    Text(Rc<str>),
    /// A counter's value, or all of its nested values joined by a string.
    Counter { name: Rc<str>, join: Option<Rc<str>>, style: ListStyle },
    OpenQuote,
    CloseQuote,
    NoOpenQuote,
    NoCloseQuote,
    Url(Rc<str>),
    /// A gradient.
    Image(Image),
}

pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

/// Styles for `position-try-fallbacks`, with the numbers of those.
pub type Tries = Rc<[(usize, Rc<ComputedStyle>)]>;

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub text: Rc<TextStyle>,

    pub display: Display,
    /// An absolutely positioned box that would have been inline-level, which
    /// decides its static position.
    pub static_inline: bool,
    /// Whether the box is an item of a flex or grid container.
    pub item: bool,
    pub position: Position,
    pub float: Float,
    pub clear: Clear,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub scrollbar_width: ScrollbarWidth,
    /// From `::-webkit-scrollbar` and its parts: width, thumb, track, and the
    /// radius of the thumb with the space around it.
    pub scrollbar: Option<(f32, Option<Color>, Option<Color>, [f32; 2])>,
    pub inset: [Size; 4],
    /// The styles from `position-try-fallbacks`, for a box that does not fit.
    pub tries: Option<Tries>,
    pub z_index: Option<i32>,
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    pub max_width: Size,
    pub max_height: Size,
    pub aspect_ratio: Option<f32>,
    /// The two numbers as they were given, or zeros without any.
    pub aspect_parts: (f32, f32),
    /// The ratio yields to an image's natural one (`auto && <ratio>`).
    pub aspect_auto: bool,
    pub border_box: bool,
    /// `Size::Auto` or `Size::Lp`.
    pub margin: [Size; 4],
    pub padding: [Lp; 4],
    pub border_width: [f32; 4],
    pub border_style: [BorderStyle; 4],
    /// `None` is `currentcolor`.
    pub border_color: [Option<Color>; 4],
    /// Top-left, top-right, bottom-right, bottom-left.
    /// Horizontal and vertical.
    pub border_radius: [(Lp, Lp); 4],
    pub outline_width: f32,
    /// Nothing for `auto`.
    pub outline_style: Option<BorderStyle>,
    pub outline_color: Option<Color>,
    /// In a link that has been visited: what this is without that, which is
    /// all that pages may know.
    pub plain: Option<Rc<ComputedStyle>>,
    pub outline_offset: f32,
    pub opacity: f32,
    pub box_shadow: Rc<[Shadow]>,
    pub transform: Rc<[Transform]>,
    pub transform_origin: (Lp, Lp),
    pub transform_depth: f32,
    /// The `translate`, `rotate` and `scale` properties, applied in that
    /// order before `transform`.
    pub translate: Option<(Lp, Lp, f32)>,
    /// An axis and the angle around it.
    pub rotate: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,

    pub background_color: Option<Color>,
    pub background: FillLayers,
    pub mask: FillLayers,

    pub vertical_align: VerticalAlign,
    pub unicode_bidi: UnicodeBidi,
    pub text_decoration: DecorationLines,
    pub text_decoration_color: Option<Color>,
    pub text_overflow: TextOverflow,
    /// `-webkit-line-clamp`.
    pub line_clamp: Option<u32>,
    /// What is in it is left out for now (`content-visibility`).
    pub skipped: bool,
    /// How large it was before that.
    pub remembered: [Option<f32>; 2],
    /// `display: -webkit-box`, the first draft of flexbox.
    pub legacy_box: bool,
    /// `list-item` together with `inline` or `flow-root`, which `display` says.
    pub also_item: bool,
    pub legacy_box_vertical: bool,
    pub content: Option<Rc<[ContentItem]>>,
    /// What the content says to those who do not see it.
    pub content_alt: Option<Rc<[ContentItem]>>,
    pub counter_reset: Rc<[(Rc<str>, i32)]>,
    pub counter_increment: Rc<[(Rc<str>, i32)]>,
    pub counter_set: Rc<[(Rc<str>, i32)]>,
    pub object_fit: ObjectFit,
    pub appearance: Appearance,
    /// What `appearance: auto` stands for.
    pub own_look: Appearance,
    /// The page restyled the control's border or background, so that those
    /// are drawn as for any other box.
    pub restyled: bool,
    /// Some value was worked out from the glyphs of a font.
    pub by_font: bool,
    pub table_layout_fixed: bool,

    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Size,
    pub order: i32,
    pub justify_content: Alignment,
    pub align_items: Alignment,
    pub align_content: Alignment,
    pub align_self: Alignment,
    pub justify_items: Alignment,
    pub justify_self: Alignment,
    pub row_gap: Lp,
    pub column_gap: Lp,

    pub grid_columns: Rc<[TrackItem]>,
    pub grid_rows: Rc<[TrackItem]>,
    pub grid_auto_columns: Rc<[Track]>,
    pub grid_auto_rows: Rc<[Track]>,
    /// By column, and dense.
    pub grid_auto_flow: (bool, bool),
    pub grid_areas: Rc<[Vec<Rc<str>>]>,
    /// Row start, column start, row end, column end.
    pub grid_placement: [GridLine; 4],
    /// Properties that do not inherit and have no field here.
    pub raw: crate::raw::Raw,
    /// How the frame that the sides, widths and heights are about sits on the
    /// page. Only layout has other ones than the page itself.
    pub turn: crate::flow::Turn,
    /// Where the box is on its `offset-path`, from its own corner. Only the
    /// fragments of a laid out page have it.
    pub motion: Option<[f32; 6]>,
    /// How much larger everything in it is than the page asks for, with
    /// `zoom`. Only styles for layout have it.
    pub zoom: f32,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            color: Color::BLACK,
            font_family: [Rc::from(crate::fonts::STANDARD)].into(),
            font_size: 16.0,
            size_origin: SizeOrigin::Keyword(3),
            font_weight: 400.0,
            italic: false,
            font_options: Rc::default(),
            locale: Locale::Other,
            casing: Casing::Other,
            language: *b"  ",
            quotation: 0,
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            text_indent: TextIndent::default(),
            text_transform: TextTransform::default(),
            white_space: WhiteSpace::Normal,
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
            line_break: LineBreak::Auto,
            hyphens: Hyphens::Manual,
            wrap_style: WrapStyle::Auto,
            tab_size: (8.0, false),
            rtl: false,
            writing_mode: WritingMode::HorizontalTb,
            text_orientation: TextOrientation::Mixed,
            letter_spacing: Lp::ZERO,
            word_spacing: Lp::ZERO,
            shadow: Rc::new([]),
            quotes: None,
            dark: false,
            list_style_type: ListStyle::Disc,
            list_style_inside: false,
            visible: true,
            collapsed: false,
            cursor: Cursor::Auto,
            pointer_events: PointerEvents::Auto,
            no_select: false,
            border_collapse: false,
            border_spacing: (0.0, 0.0),
            caption_bottom: false,
            fill: SvgPaint::Color(Some(Color::BLACK)),
            stroke: SvgPaint::None,
            stroke_width: 1.0,
            stroke_part: 0.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            fill_even_odd: false,
            stroke_round_cap: false,
            stroke_square_cap: false,
            stroke_join: LineJoin::Miter,
            accent_color: None,
            scrollbar_color: None,
            vars: Rc::default(),
            registry: Rc::default(),
            raw: Rc::default(),
        }
    }
}

impl Default for ComputedStyle {
    fn default() -> Self {
        const AUTO: Size = Size::Auto;
        const ZERO: Lp = Lp::ZERO;
        const LINE: GridLine = GridLine::Auto;
        ComputedStyle {
            text: Rc::default(),
            display: Display::Inline,
            static_inline: false,
            item: false,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            scrollbar_width: ScrollbarWidth::Auto,
            scrollbar: None,
            inset: [AUTO; 4],
            z_index: None,
            width: AUTO,
            height: AUTO,
            min_width: AUTO,
            min_height: AUTO,
            max_width: AUTO,
            max_height: AUTO,
            aspect_ratio: None,
            aspect_parts: (-1.0, -1.0),
            aspect_auto: true,
            border_box: false,
            margin: [const { Size::Lp(Lp::ZERO) }; 4],
            padding: [ZERO; 4],
            border_width: [3.0; 4],
            border_style: [BorderStyle::None; 4],
            border_color: [None; 4],
            border_radius: [const { (Lp::ZERO, Lp::ZERO) }; 4],
            outline_width: 3.0,
            outline_style: Some(BorderStyle::None),
            outline_color: None,
            plain: None,
            outline_offset: 0.0,
            opacity: 1.0,
            box_shadow: Rc::new([]),
            transform: Rc::new([]),
            transform_origin: (Lp::pct(0.5), Lp::pct(0.5)),
            transform_depth: 0.0,
            translate: None,
            rotate: None,
            scale: None,
            background_color: Some(Color::TRANSPARENT),
            background: FillLayers::default(),
            mask: FillLayers::default(),
            vertical_align: VerticalAlign::Baseline,
            unicode_bidi: UnicodeBidi::Normal,
            text_decoration: DecorationLines::default(),
            text_decoration_color: None,
            text_overflow: TextOverflow::Clip,
            line_clamp: None,
            skipped: false,
            remembered: [None; 2],
            tries: None,
            legacy_box: false,
            also_item: false,
            legacy_box_vertical: false,
            content: None,
            content_alt: None,
            counter_reset: Rc::new([]),
            counter_increment: Rc::new([]),
            counter_set: Rc::new([]),
            object_fit: ObjectFit::Fill,
            appearance: Appearance::None,
            own_look: Appearance::Auto,
            restyled: false,
            by_font: false,
            table_layout_fixed: false,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Nowrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: AUTO,
            order: 0,
            justify_content: Alignment::new(Align::Normal),
            align_items: Alignment::new(Align::Normal),
            align_content: Alignment::new(Align::Normal),
            align_self: Alignment::new(Align::Auto),
            justify_items: Alignment::new(Align::Normal),
            justify_self: Alignment::new(Align::Auto),
            row_gap: ZERO,
            column_gap: ZERO,
            grid_columns: Rc::new([]),
            grid_rows: Rc::new([]),
            grid_auto_columns: Rc::new([Track::Size(AUTO)]),
            grid_auto_rows: Rc::new([Track::Size(AUTO)]),
            grid_auto_flow: (false, false),
            grid_areas: Rc::new([]),
            grid_placement: [LINE; 4],
            raw: Rc::default(),
            turn: Default::default(),
            motion: None,
            zoom: 1.0,
        }
    }
}

impl FlexWrap {
    pub fn is_reverse(self) -> bool {
        matches!(self, FlexWrap::WrapReverse | FlexWrap::BalanceReverse)
    }
    /// Whether the lines are about as long as each other.
    pub fn balances(self) -> bool {
        matches!(self, FlexWrap::Balance | FlexWrap::BalanceReverse)
    }
}

impl ComputedStyle {
    /// Whether `content` makes a pseudo-element that has a box.
    pub fn has_content(&self) -> bool {
        self.content.as_ref().is_some_and(|c| !c.is_empty())
    }
    /// Initial values for everything that does not inherit.
    pub fn inherit_from(parent: &ComputedStyle) -> Self {
        let mut s = ComputedStyle { text: parent.text.clone(), ..Default::default() };
        if parent.justify_items.legacy {
            // This is for `align` attributes, which reach further down.
            s.justify_items = parent.justify_items;
        }
        s
    }

    /// This style on the first line of a block, where whatever comes from the
    /// block comes from its `::first-line` instead. `inner` is the innermost
    /// block around it.
    pub fn on_first_line(&self, inner: &ComputedStyle, block: &ComputedStyle, line: &ComputedStyle) -> ComputedStyle {
        let mut s = self.clone();
        let (own, near, from, to) = (Rc::make_mut(&mut s.text), &*inner.text, &*block.text, &*line.text);
        macro_rules! follow {
            ($($f:ident)*) => { $(if own.$f == near.$f && from.$f != to.$f { own.$f = to.$f.clone(); })* };
        }
        follow!(
            color font_family font_size size_origin font_weight italic
            font_options locale casing language quotation line_height text_transform overflow_wrap word_break line_break
            hyphens wrap_style tab_size letter_spacing word_spacing shadow
            quotes list_style_type list_style_inside visible cursor pointer_events
            no_select caption_bottom fill stroke stroke_width stroke_part
            fill_opacity stroke_opacity fill_even_odd stroke_round_cap stroke_square_cap stroke_join
            accent_color scrollbar_color
        );
        let names: Vec<&'static str> = from.raw.iter().chain(to.raw.iter()).map(|r| r.0).collect();
        for n in names {
            if from.raw_value(n) != to.raw_value(n) && own.raw_value(n) == near.raw_value(n) {
                own.set_raw_value(n, to.raw_value(n).cloned());
            }
        }
        s
    }

    pub fn text_mut(&mut self) -> &mut TextStyle {
        Rc::make_mut(&mut self.text)
    }

    /// Whether the text looks different in another style, but only in ways that
    /// matter to nobody before it is painted.
    pub fn recolors(&self, o: &ComputedStyle) -> bool {
        let (a, b) = (&self.text, &o.text);
        if Rc::ptr_eq(a, b) || (a.color, a.visible, a.cursor, a.pointer_events, a.no_select) == (b.color, b.visible, b.cursor, b.pointer_events, b.no_select) {
            // Nobody asks for custom properties once there are styles.
            return !Rc::ptr_eq(a, b) && a.vars != b.vars && TextStyle { vars: b.vars.clone(), ..(**a).clone() } == **b;
        }
        // The color of these is written down with the borders or the marker.
        let noted = |s: &ComputedStyle| {
            s.text.border_collapse || s.is_list_item() && s.text.list_style_type != ListStyle::None || s.raw("text-emphasis-style").is_some()
        };
        !noted(self) && !noted(o) && !a.collapsed && {
            let t = TextStyle { color: b.color, visible: b.visible, cursor: b.cursor, pointer_events: b.pointer_events, no_select: b.no_select, vars: b.vars.clone(), ..(**a).clone() };
            t == **b
        }
    }

    /// This with the colors that something in a visited link has.
    pub fn as_visited(plain: Rc<ComputedStyle>, v: &ComputedStyle) -> ComputedStyle {
        let mut s = (*plain).clone();
        let tint = |a: Color, b: Color| Color { a: a.a, ..b };
        s.text_mut().color = tint(plain.text.color, v.text.color);
        s.background_color = v.background_color;
        s.border_color = v.border_color;
        s.outline_color = v.outline_color;
        s.text_decoration_color = v.text_decoration_color;
        for name in ["fill", "stroke", "column-rule-color", "caret-color", "-webkit-text-fill-color", "-webkit-text-stroke-color", "text-emphasis-color"] {
            if plain.raw(name) != v.raw(name) {
                s.set_raw(name, v.raw(name).cloned());
            }
        }
        s.plain = Some(plain);
        s
    }

    /// The color of lines at the text.
    pub fn line_color(&self) -> Color {
        self.text_decoration_color.unwrap_or_else(|| self.text_stroke().filter(|t| t.1.a > 0).map_or_else(|| self.text_fill(), |t| t.1))
    }

    /// Whether another style differs only in properties that are not inherited
    /// and that say nothing else to what is inside.
    pub(crate) fn only_sized(&self, o: &ComputedStyle) -> bool {
        // Most changes are of something else, which is quickly seen.
        if !Rc::ptr_eq(&self.text, &o.text) && self.text != o.text || self.display != o.display || self.position != o.position {
            return false;
        }
        let s = ComputedStyle {
            width: o.width.clone(),
            height: o.height.clone(),
            min_width: o.min_width.clone(),
            min_height: o.min_height.clone(),
            max_width: o.max_width.clone(),
            max_height: o.max_height.clone(),
            margin: o.margin.clone(),
            padding: o.padding.clone(),
            inset: o.inset.clone(),
            opacity: o.opacity,
            transform: o.transform.clone(),
            background_color: o.background_color,
            ..self.clone()
        };
        s == *o
    }
    /// Whether another style differs only in ways that leave the layout alone.
    pub fn paints_only(&self, o: &ComputedStyle) -> bool {
        let s = ComputedStyle {
            opacity: o.opacity,
            transform: o.transform.clone(),
            transform_origin: o.transform_origin.clone(),
            transform_depth: o.transform_depth,
            translate: o.translate.clone(),
            rotate: o.rotate,
            scale: o.scale,
            background_color: o.background_color,
            background: if self.background.has_image() || o.background.has_image() { FillLayers { image: self.background.image.clone(), ..o.background.clone() } } else { o.background.clone() },
            box_shadow: o.box_shadow.clone(),
            border_color: o.border_color,
            border_radius: o.border_radius.clone(),
            outline_width: o.outline_width,
            outline_style: o.outline_style,
            outline_color: o.outline_color,
            plain: o.plain.clone(),
            outline_offset: o.outline_offset,
            text_decoration_color: o.text_decoration_color,
            restyled: o.restyled,
            raw: o.raw.clone(),
            text: if self.recolors(o) { o.text.clone() } else { self.text.clone() },
            ..self.clone()
        };
        // Of the properties without a field, only these leave boxes alone.
        let paints = |n: &str| {
            ["border-image-", "mask-", "corner-", "offset-", "perspective", "text-decoration-", "text-emphasis-color"].iter().any(|p| n.starts_with(p))
                || matches!(
                    n,
                    "filter" | "backdrop-filter" | "clip-path" | "border-shape" | "mix-blend-mode" | "background-blend-mode" | "isolation" | "backface-visibility"
                        | "transform-style" | "transform-box" | "will-change" | "object-position" | "image-rendering" | "column-rule-color"
                )
        };
        let lined = self.text_decoration.any();
        let same = |a: &crate::raw::Raw, b: &crate::raw::Raw| a.iter().filter(|e| !paints(e.0) || lined && e.0.starts_with("text-decoration-")).all(|e| b.iter().any(|f| f == e));
        // Lines go around the corners of some floats.
        let round = |s: &Self| (s.border_radius.clone(), s.corner_shapes());
        if !self.raw.is_empty() && self.raw("shape-outside").is_some() && round(self) != round(o) {
            return false;
        }
        same(&self.raw, &o.raw) && same(&o.raw, &self.raw) && s == *o && self.holds_fixed() == o.holds_fixed()
    }

    /// Used border width: zero when the style is `none` or `hidden`.
    pub fn border(&self, side: usize) -> f32 {
        match self.border_style[side] {
            BorderStyle::None | BorderStyle::Hidden => 0.0,
            _ => self.border_width[side],
        }
    }
    pub fn border_color(&self, side: usize) -> Color {
        self.border_color[side].unwrap_or(self.text.color)
    }
    pub fn background_fill(&self) -> Color {
        self.background_color.unwrap_or(self.text.color)
    }
    pub fn is_transformed(&self) -> bool {
        !self.transform.is_empty() || self.translate.is_some() || self.rotate.is_some() || self.scale.is_some() || self.motion.is_some() || !self.raw.is_empty() && self.raw("offset-path").is_some()
    }
    /// Whether the box has a marker.
    pub fn is_list_item(&self) -> bool {
        self.display == Display::ListItem || self.also_item
    }
    pub fn is_floating(&self) -> bool {
        // Items of flex containers and grids do not float, whatever they say.
        self.float != Float::None && !self.item
    }
    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }
    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }
    pub fn clips(&self) -> bool {
        self.overflow_x != Overflow::Visible || self.overflow_y != Overflow::Visible
    }
    /// Whether `contain` keeps everything drawn within the box.
    pub fn contains_paint(&self) -> bool {
        !self.display.is_inline_box() && self.contains_paint_if_replaced()
    }
    /// The same for what is a box of its own even if its display is inline.
    pub fn contains_paint_if_replaced(&self) -> bool {
        let keeps = |t: &Token| ["paint", "strict", "content"].iter().any(|k| t.is_ident(k));
        !self.raw.is_empty()
            && self.can_contain()
            && (self.raw("contain").is_some_and(|v| v.iter().any(keeps)) || self.content_visibility() != Skipping::Never)
    }
    /// The box that `overflow: clip` cuts at, if one is named, and how far
    /// beyond it.
    pub fn clip_margin(&self) -> (Option<ClipBox>, f32) {
        let (mut b, mut by) = (None, 0.0);
        for t in self.raw("overflow-clip-margin").into_iter().flat_map(|v| v.iter()) {
            match t {
                Token::Dimension(v, _) => by = *v,
                t if t.is_ident("content-box") => b = Some(ClipBox::Content),
                t if t.is_ident("padding-box") => b = Some(ClipBox::Padding),
                t if t.is_ident("border-box") => b = Some(ClipBox::Border),
                _ => {}
            }
        }
        (b, by)
    }
    /// How wide scroll bars are, given their usual width.
    pub fn bar_width(&self, usual: f32) -> f32 {
        match (self.scrollbar_width, self.scrollbar) {
            _ if usual == 0.0 => 0.0,
            (ScrollbarWidth::None, _) => 0.0,
            (ScrollbarWidth::Thin, _) => 11.0,
            (_, Some((w, ..))) => w,
            _ => usual,
        }
    }
    /// Whether the space of scroll bars is kept on one or both of the sides
    /// that lines start and end at.
    pub fn gutters(&self) -> (bool, bool) {
        let has = |k: &str| self.raw("scrollbar-gutter").is_some_and(|v| v.iter().any(|t| matches!(t, crate::tokenizer::Token::Ident(i) if i.eq_ignore_ascii_case(k))));
        (has("stable"), has("both-edges"))
    }
    /// Clips and can be scrolled, if only by scripts.
    pub fn is_scroll_container(&self) -> bool {
        let scrolls = |o| matches!(o, Overflow::Hidden | Overflow::Scroll | Overflow::Auto);
        scrolls(self.overflow_x) || scrolls(self.overflow_y)
    }
    /// Whether it scrolls to the side, or up and down.
    pub fn scrolls(&self, flat: bool) -> bool {
        !matches!(if flat { self.overflow_x } else { self.overflow_y }, Overflow::Visible | Overflow::Clip)
    }
    pub fn has_background(&self) -> bool {
        self.background_fill().a != 0 || self.background.has_image()
    }
}

/// What `content-visibility` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skipping {
    Never,
    /// While it is far from what can be seen.
    Auto,
    Always,
}

/// The edges that `overflow-clip-margin` counts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipBox {
    Content,
    Padding,
    Border,
}

impl TextStyle {
    /// `overflow-wrap`, for which `word-break` has another name too.
    pub fn wrapping(&self) -> OverflowWrap {
        if self.word_break == WordBreak::BreakWord { OverflowWrap::Anywhere } else { self.overflow_wrap }
    }
    /// Whether the family list is just the generic `monospace`.
    pub fn is_monospace(&self) -> bool {
        matches!(&self.font_family[..], [f] if f.eq_ignore_ascii_case("monospace"))
    }
}

#[allow(clippy::derivable_impls)]
impl Default for Overflow {
    fn default() -> Self {
        Overflow::Visible
    }
}
