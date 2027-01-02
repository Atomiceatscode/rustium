//! HTML tokenizer (HTML Standard §13.2.5).
//!
//! Every variant of [`State`] corresponds to one state in the specification.

use crate::entities::ENTITIES;
use rustium_dom::Attribute;
use std::collections::VecDeque;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag {
    pub name: String,
    pub attrs: Vec<Attribute>,
    pub self_closing: bool,
}

impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doctype {
    pub name: Option<String>,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub force_quirks: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Doctype(Doctype),
    Start(Tag),
    End(Tag),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
    Char(char),
    Eof,
}

/// The three text-only content models that share the "less-than sign / end tag
/// open / end tag name" state shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawKind {
    Rcdata,
    Rawtext,
    Script,
    ScriptEscaped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
    TagOpen,
    EndTagOpen,
    TagName,
    RawLessThan(RawKind),
    RawEndTagOpen(RawKind),
    RawEndTagName(RawKind),
    ScriptEscapeStart,
    ScriptEscapeStartDash,
    ScriptEscaped,
    ScriptEscapedDash,
    ScriptEscapedDashDash,
    ScriptDoubleEscapeStart,
    ScriptDoubleEscaped,
    ScriptDoubleEscapedDash,
    ScriptDoubleEscapedDashDash,
    ScriptDoubleEscapedLessThan,
    ScriptDoubleEscapeEnd,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    AttrValueDouble,
    AttrValueSingle,
    AttrValueUnquoted,
    AfterAttrValueQuoted,
    SelfClosingStartTag,
    BogusComment,
    MarkupDeclarationOpen,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentLessThan,
    CommentLessThanBang,
    CommentLessThanBangDash,
    CommentLessThanBangDashDash,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
    AfterDoctypePublicKeyword,
    BeforeDoctypePublicId,
    DoctypePublicId(char),
    AfterDoctypePublicId,
    BetweenDoctypeIds,
    AfterDoctypeSystemKeyword,
    BeforeDoctypeSystemId,
    DoctypeSystemId(char),
    AfterDoctypeSystemId,
    BogusDoctype,
    CdataSection,
    CdataSectionBracket,
    CdataSectionEnd,
    PiOpen,
    PiTarget,
    AfterPiTarget,
    PiData,
    PiQuestionable,
    CharRef,
    NamedCharRef,
    AmbiguousAmpersand,
    NumericCharRef,
    HexCharRefStart,
    HexCharRef,
    DecimalCharRef,
    NumericCharRefEnd,
}

const REPLACEMENT: char = '\u{fffd}';

fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | ' ')
}

/// Normalises newlines as described in "Preprocessing the input stream".
pub fn preprocess(input: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(input.len());
    let mut it = input.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            it.next_if_eq(&'\n');
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

pub struct Tokenizer {
    input: Vec<char>,
    pos: usize,
    pub state: State,
    return_state: State,
    queue: VecDeque<Token>,
    tag: Tag,
    tag_is_end: bool,
    comment: String,
    doctype: Doctype,
    pi: (String, String),
    temp: String,
    /// Used to decide whether an end tag token is "appropriate".
    pub last_start_tag: String,
    char_ref: u32,
    /// Set by the tree builder while the adjusted current node is foreign.
    pub allow_cdata: bool,
    /// Insertion points of running scripts, the innermost last. Input after
    /// the last one must wait.
    limits: Vec<usize>,
    /// More input may still be written.
    pub open_ended: bool,
}

impl Tokenizer {
    pub fn new(input: &str) -> Self {
        Self {
            input: preprocess(input),
            pos: 0,
            state: State::Data,
            return_state: State::Data,
            queue: VecDeque::new(),
            tag: Tag::default(),
            tag_is_end: false,
            comment: String::new(),
            doctype: Doctype::default(),
            pi: Default::default(),
            temp: String::new(),
            last_start_tag: String::new(),
            char_ref: 0,
            allow_cdata: false,
            limits: Vec::new(),
            open_ended: false,
        }
    }

    /// The line of the current position. `known` keeps where that was last
    /// asked, so that long documents are only gone through once.
    pub fn line(&self, known: &mut (usize, u32)) -> u32 {
        if known.0 > self.pos {
            *known = (0, 0);
        }
        known.1 += self.input[known.0..self.pos.min(self.input.len())].iter().filter(|&&c| c == '\n').count() as u32;
        known.0 = self.pos.min(self.input.len());
        known.1 + 1
    }
    /// How many characters have been read.
    pub fn position(&self) -> usize {
        self.pos
    }
    /// Makes the current position the insertion point of `document.write`.
    pub fn push_limit(&mut self) {
        self.limits.push(self.pos);
    }
    pub fn pop_limit(&mut self) {
        self.limits.pop();
    }
    /// Adds input at the insertion point, or at the end if there is none.
    pub fn write(&mut self, text: &str) {
        let at = self.limits.last().copied().unwrap_or(self.input.len());
        let new = preprocess(text);
        self.limits.iter_mut().for_each(|l| *l += new.len());
        self.input.splice(at..at, new);
    }

    /// Whether what comes next ends too early to tell what it is.
    fn is_cut(&self, end: usize) -> bool {
        let left = &self.input[self.pos..end];
        if left.len() > 40 {
            return false;
        }
        let begins = |s: &str| left.len() < s.len() && left.iter().zip(s.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b));
        match self.state {
            State::NamedCharRef => {
                let name: String = left.iter().collect();
                let i = ENTITIES.partition_point(|(k, _)| *k <= name.as_str());
                let is_whole = i > 0 && ENTITIES[i - 1].0 == name;
                !name.ends_with(';') && (is_whole || ENTITIES.get(i).is_some_and(|e| e.0.starts_with(&name)))
            }
            State::MarkupDeclarationOpen => begins("--") || begins("DOCTYPE") || begins("[CDATA["),
            State::AfterDoctypeName => begins("PUBLIC") || begins("SYSTEM"),
            _ => false,
        }
    }
    /// Adds input at the end.
    pub fn append(&mut self, text: &str) {
        self.input.extend(preprocess(text));
    }

    /// The characters that come next and are only text. Each would be a token
    /// of its own.
    pub fn plain_run(&mut self) -> String {
        let amp = match self.state {
            State::Data | State::Rcdata => '&',
            State::Rawtext | State::ScriptData => '<',
            _ => return String::new(),
        };
        if !self.queue.is_empty() {
            return String::new();
        }
        let end = self.limits.last().map_or(self.input.len(), |&l| l.min(self.input.len()));
        let rest = self.input.get(self.pos..end).unwrap_or_default();
        let n = rest.iter().position(|&c| c == '<' || c == amp || c == '\0').unwrap_or(rest.len());
        self.pos += n;
        rest[..n].iter().collect()
    }

    /// The next token, or `None` if it takes input that has to wait.
    pub fn poll_token(&mut self) -> Option<Token> {
        loop {
            if let Some(t) = self.queue.pop_front() {
                return Some(t);
            }
            let end = match self.limits.last() {
                Some(&l) => l,
                None if self.open_ended => self.input.len(),
                None => usize::MAX,
            };
            if self.pos >= end || end != usize::MAX && self.is_cut(end) {
                return None;
            }
            self.step();
        }
    }

    pub fn next_token(&mut self) -> Token {
        loop {
            if let Some(t) = self.queue.pop_front() {
                return t;
            }
            self.step();
        }
    }

    fn emit(&mut self, c: char) {
        self.queue.push_back(Token::Char(c));
    }
    fn emit_str(&mut self, s: &str) {
        self.queue.extend(s.chars().map(Token::Char));
    }
    fn emit_temp(&mut self) {
        let t = std::mem::take(&mut self.temp);
        self.emit_str(&t);
    }
    fn emit_eof(&mut self) {
        self.queue.push_back(Token::Eof);
    }
    fn emit_comment(&mut self) {
        let c = std::mem::take(&mut self.comment);
        self.queue.push_back(Token::Comment(c));
    }
    fn emit_doctype(&mut self) {
        let d = std::mem::take(&mut self.doctype);
        self.queue.push_back(Token::Doctype(d));
    }
    fn emit_pi(&mut self) {
        let (target, data) = std::mem::take(&mut self.pi);
        self.queue.push_back(Token::ProcessingInstruction { target, data });
    }
    fn emit_tag(&mut self) {
        let mut tag = std::mem::take(&mut self.tag);
        // Duplicate attributes: the first occurrence wins.
        let mut i = 0;
        while i < tag.attrs.len() {
            if tag.attrs[..i].iter().any(|a| a.name == tag.attrs[i].name) {
                tag.attrs.remove(i);
            } else {
                i += 1;
            }
        }
        self.queue.push_back(if self.tag_is_end {
            Token::End(tag)
        } else {
            self.last_start_tag.clone_from(&tag.name);
            Token::Start(tag)
        });
    }

    fn new_tag(&mut self, end: bool) {
        self.tag = Tag::default();
        self.tag_is_end = end;
    }
    fn new_attr(&mut self) {
        self.tag.attrs.push(Attribute::new("", ""));
    }
    fn attr_name(&mut self, c: char) {
        self.tag.attrs.last_mut().unwrap().name.push(c);
    }
    fn attr_value(&mut self, c: char) {
        self.tag.attrs.last_mut().unwrap().value.push(c);
    }

    fn lookahead(&self, s: &str, ignore_case: bool) -> bool {
        let rest = &self.input[self.pos.min(self.input.len())..];
        let n = s.chars().count();
        rest.len() >= n
            && s.chars().zip(rest).all(|(a, &b)| a == b || (ignore_case && a.eq_ignore_ascii_case(&b)))
    }

    fn in_attribute(&self) -> bool {
        matches!(self.return_state, State::AttrValueDouble | State::AttrValueSingle | State::AttrValueUnquoted)
    }

    /// "Flush code points consumed as a character reference".
    fn flush_char_ref(&mut self) {
        let t = std::mem::take(&mut self.temp);
        if self.in_attribute() {
            self.tag.attrs.last_mut().unwrap().value.push_str(&t);
        } else {
            self.emit_str(&t);
        }
    }

    fn raw_text_state(kind: RawKind) -> State {
        match kind {
            RawKind::Rcdata => State::Rcdata,
            RawKind::Rawtext => State::Rawtext,
            RawKind::Script => State::ScriptData,
            RawKind::ScriptEscaped => State::ScriptEscaped,
        }
    }

    fn temp_to_comment(&mut self) {
        self.comment = format!("?{}", self.temp);
        self.temp.clear();
    }

    fn step(&mut self) {
        use State::*;
        let c = self.input.get(self.pos).copied();
        self.pos += 1;
        // Runs the current input character again in another state.
        macro_rules! reconsume {
            ($s:expr) => {{
                self.pos -= 1;
                self.state = $s;
            }};
        }
        match self.state {
            Data => match c {
                Some('&') => {
                    self.return_state = Data;
                    self.state = CharRef;
                }
                Some('<') => self.state = TagOpen,
                Some(c) => self.emit(c),
                None => self.emit_eof(),
            },
            Rcdata => match c {
                Some('&') => {
                    self.return_state = Rcdata;
                    self.state = CharRef;
                }
                Some('<') => self.state = RawLessThan(RawKind::Rcdata),
                Some('\0') => self.emit(REPLACEMENT),
                Some(c) => self.emit(c),
                None => self.emit_eof(),
            },
            Rawtext | ScriptData => match c {
                Some('<') => {
                    self.state =
                        RawLessThan(if self.state == Rawtext { RawKind::Rawtext } else { RawKind::Script })
                }
                Some('\0') => self.emit(REPLACEMENT),
                Some(c) => self.emit(c),
                None => self.emit_eof(),
            },
            Plaintext => match c {
                Some('\0') => self.emit(REPLACEMENT),
                Some(c) => self.emit(c),
                None => self.emit_eof(),
            },
            TagOpen => match c {
                Some('!') => self.state = MarkupDeclarationOpen,
                Some('/') => self.state = EndTagOpen,
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(false);
                    reconsume!(TagName)
                }
                Some('?') => {
                    self.temp.clear();
                    self.state = PiOpen;
                }
                None => {
                    self.emit('<');
                    self.emit_eof();
                }
                Some(_) => {
                    self.emit('<');
                    reconsume!(Data)
                }
            },
            EndTagOpen => match c {
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(true);
                    reconsume!(TagName)
                }
                Some('>') => self.state = Data,
                None => {
                    self.emit_str("</");
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.clear();
                    reconsume!(BogusComment)
                }
            },
            TagName => match c {
                Some(c) if is_space(c) => self.state = BeforeAttrName,
                Some('/') => self.state = SelfClosingStartTag,
                Some('>') => {
                    self.state = Data;
                    self.emit_tag();
                }
                Some('\0') => self.tag.name.push(REPLACEMENT),
                Some(c) => self.tag.name.push(c.to_ascii_lowercase()),
                None => self.emit_eof(),
            },
            RawLessThan(kind) => match c {
                Some('/') => {
                    self.temp.clear();
                    self.state = RawEndTagOpen(kind);
                }
                Some('!') if kind == RawKind::Script => {
                    self.state = ScriptEscapeStart;
                    self.emit_str("<!");
                }
                Some(c) if kind == RawKind::ScriptEscaped && c.is_ascii_alphabetic() => {
                    self.temp.clear();
                    self.emit('<');
                    reconsume!(ScriptDoubleEscapeStart)
                }
                _ => {
                    self.emit('<');
                    reconsume!(Self::raw_text_state(kind))
                }
            },
            RawEndTagOpen(kind) => match c {
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(true);
                    reconsume!(RawEndTagName(kind))
                }
                _ => {
                    self.emit_str("</");
                    reconsume!(Self::raw_text_state(kind))
                }
            },
            RawEndTagName(kind) => {
                let appropriate = self.tag.name == self.last_start_tag;
                match c {
                    Some(c) if appropriate && is_space(c) => self.state = BeforeAttrName,
                    Some('/') if appropriate => self.state = SelfClosingStartTag,
                    Some('>') if appropriate => {
                        self.state = Data;
                        self.emit_tag();
                    }
                    Some(c) if c.is_ascii_alphabetic() => {
                        self.tag.name.push(c.to_ascii_lowercase());
                        self.temp.push(c);
                    }
                    _ => {
                        self.emit_str("</");
                        self.emit_temp();
                        reconsume!(Self::raw_text_state(kind))
                    }
                }
            }
            ScriptEscapeStart | ScriptEscapeStartDash => match c {
                Some('-') => {
                    self.state =
                        if self.state == ScriptEscapeStart { ScriptEscapeStartDash } else { ScriptEscapedDashDash };
                    self.emit('-');
                }
                _ => reconsume!(ScriptData),
            },
            ScriptEscaped | ScriptEscapedDash | ScriptEscapedDashDash => match c {
                Some('-') => {
                    self.state =
                        if self.state == ScriptEscaped { ScriptEscapedDash } else { ScriptEscapedDashDash };
                    self.emit('-');
                }
                Some('<') => self.state = RawLessThan(RawKind::ScriptEscaped),
                Some('>') if self.state == ScriptEscapedDashDash => {
                    self.state = ScriptData;
                    self.emit('>');
                }
                Some(c) => {
                    self.state = ScriptEscaped;
                    self.emit(if c == '\0' { REPLACEMENT } else { c });
                }
                None => self.emit_eof(),
            },
            ScriptDoubleEscapeStart | ScriptDoubleEscapeEnd => {
                let (on_script, otherwise) = if self.state == ScriptDoubleEscapeStart {
                    (ScriptDoubleEscaped, ScriptEscaped)
                } else {
                    (ScriptEscaped, ScriptDoubleEscaped)
                };
                match c {
                    Some(c) if is_space(c) || matches!(c, '/' | '>') => {
                        self.state = if self.temp == "script" { on_script } else { otherwise };
                        self.emit(c);
                    }
                    Some(c) if c.is_ascii_alphabetic() => {
                        self.temp.push(c.to_ascii_lowercase());
                        self.emit(c);
                    }
                    _ => reconsume!(otherwise),
                }
            }
            ScriptDoubleEscaped | ScriptDoubleEscapedDash | ScriptDoubleEscapedDashDash => match c {
                Some('-') => {
                    self.state = if self.state == ScriptDoubleEscaped {
                        ScriptDoubleEscapedDash
                    } else {
                        ScriptDoubleEscapedDashDash
                    };
                    self.emit('-');
                }
                Some('<') => {
                    self.state = ScriptDoubleEscapedLessThan;
                    self.emit('<');
                }
                Some('>') if self.state == ScriptDoubleEscapedDashDash => {
                    self.state = ScriptData;
                    self.emit('>');
                }
                Some(c) => {
                    self.state = ScriptDoubleEscaped;
                    self.emit(if c == '\0' { REPLACEMENT } else { c });
                }
                None => self.emit_eof(),
            },
            ScriptDoubleEscapedLessThan => match c {
                Some('/') => {
                    self.temp.clear();
                    self.state = ScriptDoubleEscapeEnd;
                    self.emit('/');
                }
                _ => reconsume!(ScriptDoubleEscaped),
            },
            BeforeAttrName => match c {
                Some(c) if is_space(c) => {}
                Some('/' | '>') | None => reconsume!(AfterAttrName),
                Some('=') => {
                    self.new_attr();
                    self.attr_name('=');
                    self.state = AttrName;
                }
                Some(_) => {
                    self.new_attr();
                    reconsume!(AttrName)
                }
            },
            AttrName => match c {
                None | Some('\t' | '\n' | '\x0c' | ' ' | '/' | '>') => reconsume!(AfterAttrName),
                Some('=') => self.state = BeforeAttrValue,
                Some('\0') => self.attr_name(REPLACEMENT),
                Some(c) => self.attr_name(c.to_ascii_lowercase()),
            },
            AfterAttrName => match c {
                Some(c) if is_space(c) => {}
                Some('/') => self.state = SelfClosingStartTag,
                Some('=') => self.state = BeforeAttrValue,
                Some('>') => {
                    self.state = Data;
                    self.emit_tag();
                }
                None => self.emit_eof(),
                Some(_) => {
                    self.new_attr();
                    reconsume!(AttrName)
                }
            },
            BeforeAttrValue => match c {
                Some(c) if is_space(c) => {}
                Some('"') => self.state = AttrValueDouble,
                Some('\'') => self.state = AttrValueSingle,
                Some('>') => {
                    self.state = Data;
                    self.emit_tag();
                }
                _ => reconsume!(AttrValueUnquoted),
            },
            AttrValueDouble | AttrValueSingle => {
                let quote = if self.state == AttrValueDouble { '"' } else { '\'' };
                match c {
                    Some(c) if c == quote => self.state = AfterAttrValueQuoted,
                    Some('&') => {
                        self.return_state = self.state;
                        self.state = CharRef;
                    }
                    Some('\0') => self.attr_value(REPLACEMENT),
                    Some(c) => self.attr_value(c),
                    None => self.emit_eof(),
                }
            }
            AttrValueUnquoted => match c {
                Some(c) if is_space(c) => self.state = BeforeAttrName,
                Some('&') => {
                    self.return_state = AttrValueUnquoted;
                    self.state = CharRef;
                }
                Some('>') => {
                    self.state = Data;
                    self.emit_tag();
                }
                Some('\0') => self.attr_value(REPLACEMENT),
                Some(c) => self.attr_value(c),
                None => self.emit_eof(),
            },
            AfterAttrValueQuoted => match c {
                Some(c) if is_space(c) => self.state = BeforeAttrName,
                Some('/') => self.state = SelfClosingStartTag,
                Some('>') => {
                    self.state = Data;
                    self.emit_tag();
                }
                None => self.emit_eof(),
                Some(_) => reconsume!(BeforeAttrName),
            },
            SelfClosingStartTag => match c {
                Some('>') => {
                    self.tag.self_closing = true;
                    self.state = Data;
                    self.emit_tag();
                }
                None => self.emit_eof(),
                Some(_) => reconsume!(BeforeAttrName),
            },
            BogusComment => match c {
                Some('>') => {
                    self.state = Data;
                    self.emit_comment();
                }
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(c) => self.comment.push(if c == '\0' { REPLACEMENT } else { c }),
            },
            MarkupDeclarationOpen => {
                self.pos -= 1;
                self.comment.clear();
                if self.lookahead("--", false) {
                    self.pos += 2;
                    self.state = CommentStart;
                } else if self.lookahead("DOCTYPE", true) {
                    self.pos += 7;
                    self.state = Doctype;
                } else if self.lookahead("[CDATA[", false) {
                    self.pos += 7;
                    if self.allow_cdata {
                        self.state = CdataSection;
                    } else {
                        self.comment.push_str("[CDATA[");
                        self.state = BogusComment;
                    }
                } else {
                    self.state = BogusComment;
                }
            }
            CommentStart => match c {
                Some('-') => self.state = CommentStartDash,
                Some('>') => {
                    self.state = Data;
                    self.emit_comment();
                }
                _ => reconsume!(Comment),
            },
            CommentStartDash => match c {
                Some('-') => self.state = CommentEnd,
                Some('>') => {
                    self.state = Data;
                    self.emit_comment();
                }
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push('-');
                    reconsume!(Comment)
                }
            },
            Comment => match c {
                Some('<') => {
                    self.comment.push('<');
                    self.state = CommentLessThan;
                }
                Some('-') => self.state = CommentEndDash,
                Some(c) => self.comment.push(if c == '\0' { REPLACEMENT } else { c }),
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
            },
            CommentLessThan => match c {
                Some('!') => {
                    self.comment.push('!');
                    self.state = CommentLessThanBang;
                }
                Some('<') => self.comment.push('<'),
                _ => reconsume!(Comment),
            },
            CommentLessThanBang => match c {
                Some('-') => self.state = CommentLessThanBangDash,
                _ => reconsume!(Comment),
            },
            CommentLessThanBangDash => match c {
                Some('-') => self.state = CommentLessThanBangDashDash,
                _ => reconsume!(CommentEndDash),
            },
            CommentLessThanBangDashDash => reconsume!(CommentEnd),
            CommentEndDash => match c {
                Some('-') => self.state = CommentEnd,
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push('-');
                    reconsume!(Comment)
                }
            },
            CommentEnd => match c {
                Some('>') => {
                    self.state = Data;
                    self.emit_comment();
                }
                Some('!') => self.state = CommentEndBang,
                Some('-') => self.comment.push('-'),
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push_str("--");
                    reconsume!(Comment)
                }
            },
            CommentEndBang => match c {
                Some('-') => {
                    self.comment.push_str("--!");
                    self.state = CommentEndDash;
                }
                Some('>') => {
                    self.state = Data;
                    self.emit_comment();
                }
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push_str("--!");
                    reconsume!(Comment)
                }
            },
            CdataSection => match c {
                Some(']') => self.state = CdataSectionBracket,
                Some(c) => self.emit(c),
                None => self.emit_eof(),
            },
            CdataSectionBracket => match c {
                Some(']') => self.state = CdataSectionEnd,
                _ => {
                    self.emit(']');
                    reconsume!(CdataSection)
                }
            },
            CdataSectionEnd => match c {
                Some(']') => self.emit(']'),
                Some('>') => self.state = Data,
                _ => {
                    self.emit_str("]]");
                    reconsume!(CdataSection)
                }
            },
            PiOpen => match c {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => reconsume!(PiTarget),
                None => self.emit_eof(),
                Some(_) => {
                    self.temp_to_comment();
                    reconsume!(BogusComment)
                }
            },
            PiTarget => match c {
                Some(c) if is_space(c) || matches!(c, '?' | '>') => {
                    if ["xml", "xml-stylesheet"].iter().any(|t| self.temp.eq_ignore_ascii_case(t)) {
                        self.temp_to_comment();
                        reconsume!(BogusComment)
                    } else {
                        self.pi = (std::mem::take(&mut self.temp), String::new());
                        reconsume!(AfterPiTarget)
                    }
                }
                Some(c) if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') => self.temp.push(c),
                None => self.emit_eof(),
                Some(_) => {
                    self.temp_to_comment();
                    reconsume!(BogusComment)
                }
            },
            AfterPiTarget => match c {
                Some(c) if is_space(c) => {}
                _ => reconsume!(PiData),
            },
            PiData => match c {
                Some('?') => self.state = PiQuestionable,
                Some('>') => {
                    self.state = Data;
                    self.emit_pi();
                }
                None => self.emit_eof(),
                Some(c) => self.pi.1.push(c),
            },
            PiQuestionable => match c {
                Some('>') => {
                    self.state = Data;
                    self.emit_pi();
                }
                None => self.emit_eof(),
                Some(_) => {
                    self.pi.1.push('?');
                    reconsume!(PiData)
                }
            },
            CharRef => {
                self.temp.clear();
                self.temp.push('&');
                match c {
                    Some(c) if c.is_ascii_alphanumeric() => reconsume!(NamedCharRef),
                    Some('#') => {
                        self.temp.push('#');
                        self.state = NumericCharRef;
                    }
                    _ => {
                        self.flush_char_ref();
                        reconsume!(self.return_state)
                    }
                }
            }
            NamedCharRef => {
                self.pos -= 1;
                match longest_entity(&self.input[self.pos..]) {
                    Some((name, value)) => {
                        self.pos += name.len();
                        let next = self.input.get(self.pos);
                        let legacy = self.in_attribute()
                            && !name.ends_with(';')
                            && next.is_some_and(|&c| c == '=' || c.is_ascii_alphanumeric());
                        if legacy {
                            self.temp.push_str(name);
                        } else {
                            self.temp = value.to_string();
                        }
                        self.flush_char_ref();
                        self.state = self.return_state;
                    }
                    None => {
                        self.flush_char_ref();
                        self.state = AmbiguousAmpersand;
                    }
                }
            }
            AmbiguousAmpersand => match c {
                Some(c) if c.is_ascii_alphanumeric() => {
                    if self.in_attribute() {
                        self.attr_value(c);
                    } else {
                        self.emit(c);
                    }
                }
                _ => reconsume!(self.return_state),
            },
            NumericCharRef => {
                self.char_ref = 0;
                match c {
                    Some(c @ ('x' | 'X')) => {
                        self.temp.push(c);
                        self.state = HexCharRefStart;
                    }
                    Some(c) if c.is_ascii_digit() => reconsume!(DecimalCharRef),
                    _ => {
                        self.flush_char_ref();
                        reconsume!(self.return_state)
                    }
                }
            }
            HexCharRefStart => match c {
                Some(c) if c.is_ascii_hexdigit() => reconsume!(HexCharRef),
                _ => {
                    self.flush_char_ref();
                    reconsume!(self.return_state)
                }
            },
            HexCharRef | DecimalCharRef => {
                let radix = if self.state == HexCharRef { 16 } else { 10 };
                match c.and_then(|c| c.to_digit(radix)) {
                    Some(d) => self.char_ref = self.char_ref.saturating_mul(radix).saturating_add(d),
                    None if c == Some(';') => self.state = NumericCharRefEnd,
                    None => reconsume!(NumericCharRefEnd),
                }
            }
            NumericCharRefEnd => {
                self.pos -= 1;
                self.temp = numeric_char_ref(self.char_ref).to_string();
                self.flush_char_ref();
                self.state = self.return_state;
            }
            _ => self.step_doctype(c),
        }
    }

    fn step_doctype(&mut self, c: Option<char>) {
        use State::*;
        macro_rules! reconsume {
            ($s:expr) => {{
                self.pos -= 1;
                self.state = $s;
            }};
        }
        // Shared handling: EOF anywhere forces quirks and flushes the token.
        if c.is_none() && !matches!(self.state, Doctype | BogusDoctype) {
            if self.state != AfterDoctypeSystemId || c.is_none() {
                self.doctype.force_quirks = true;
            }
            self.emit_doctype();
            self.emit_eof();
            return;
        }
        match self.state {
            Doctype => match c {
                Some(c) if is_space(c) => self.state = BeforeDoctypeName,
                None => {
                    self.doctype = self::Doctype { force_quirks: true, ..Default::default() };
                    self.emit_doctype();
                    self.emit_eof();
                }
                Some(_) => reconsume!(BeforeDoctypeName),
            },
            BeforeDoctypeName => match c {
                Some(c) if is_space(c) => {}
                Some('>') => {
                    self.doctype = self::Doctype { force_quirks: true, ..Default::default() };
                    self.state = Data;
                    self.emit_doctype();
                }
                _ => {
                    self.doctype = self::Doctype { name: Some(String::new()), ..Default::default() };
                    reconsume!(DoctypeName)
                }
            },
            DoctypeName => match c {
                Some(c) if is_space(c) => self.state = AfterDoctypeName,
                Some('>') => {
                    self.state = Data;
                    self.emit_doctype();
                }
                Some(c) => self
                    .doctype
                    .name
                    .get_or_insert_default()
                    .push(if c == '\0' { REPLACEMENT } else { c.to_ascii_lowercase() }),
                None => {}
            },
            AfterDoctypeName => match c {
                Some(c) if is_space(c) => {}
                Some('>') => {
                    self.state = Data;
                    self.emit_doctype();
                }
                _ => {
                    self.pos -= 1;
                    if self.lookahead("PUBLIC", true) {
                        self.pos += 6;
                        self.state = AfterDoctypePublicKeyword;
                    } else if self.lookahead("SYSTEM", true) {
                        self.pos += 6;
                        self.state = AfterDoctypeSystemKeyword;
                    } else {
                        self.doctype.force_quirks = true;
                        self.state = BogusDoctype;
                    }
                }
            },
            AfterDoctypePublicKeyword | BeforeDoctypePublicId => match c {
                Some(c) if is_space(c) => self.state = BeforeDoctypePublicId,
                Some(q @ ('"' | '\'')) => {
                    self.doctype.public_id = Some(String::new());
                    self.state = DoctypePublicId(q);
                }
                Some('>') => {
                    self.doctype.force_quirks = true;
                    self.state = Data;
                    self.emit_doctype();
                }
                _ => {
                    self.doctype.force_quirks = true;
                    reconsume!(BogusDoctype)
                }
            },
            DoctypePublicId(q) | DoctypeSystemId(q) => {
                let public = matches!(self.state, DoctypePublicId(_));
                match c {
                    Some(c) if c == q => {
                        self.state = if public { AfterDoctypePublicId } else { AfterDoctypeSystemId }
                    }
                    Some('>') => {
                        self.doctype.force_quirks = true;
                        self.state = Data;
                        self.emit_doctype();
                    }
                    Some(c) => {
                        let id = if public { &mut self.doctype.public_id } else { &mut self.doctype.system_id };
                        id.get_or_insert_default().push(if c == '\0' { REPLACEMENT } else { c });
                    }
                    None => {}
                }
            }
            AfterDoctypePublicId | BetweenDoctypeIds => match c {
                Some(c) if is_space(c) => self.state = BetweenDoctypeIds,
                Some('>') => {
                    self.state = Data;
                    self.emit_doctype();
                }
                Some(q @ ('"' | '\'')) => {
                    self.doctype.system_id = Some(String::new());
                    self.state = DoctypeSystemId(q);
                }
                _ => {
                    self.doctype.force_quirks = true;
                    reconsume!(BogusDoctype)
                }
            },
            AfterDoctypeSystemKeyword | BeforeDoctypeSystemId => match c {
                Some(c) if is_space(c) => self.state = BeforeDoctypeSystemId,
                Some(q @ ('"' | '\'')) => {
                    self.doctype.system_id = Some(String::new());
                    self.state = DoctypeSystemId(q);
                }
                Some('>') => {
                    self.doctype.force_quirks = true;
                    self.state = Data;
                    self.emit_doctype();
                }
                _ => {
                    self.doctype.force_quirks = true;
                    reconsume!(BogusDoctype)
                }
            },
            AfterDoctypeSystemId => match c {
                Some(c) if is_space(c) => {}
                Some('>') => {
                    self.state = Data;
                    self.emit_doctype();
                }
                // Not a quirks trigger, per the specification.
                _ => reconsume!(BogusDoctype),
            },
            BogusDoctype => match c {
                Some('>') => {
                    self.state = Data;
                    self.emit_doctype();
                }
                None => {
                    self.emit_doctype();
                    self.emit_eof();
                }
                Some(_) => {}
            },
            s => unreachable!("state {s:?} is handled in step()"),
        }
    }
}

/// Finds the longest named character reference that prefixes `input`.
fn longest_entity(input: &[char]) -> Option<(&'static str, &'static str)> {
    let mut best = None;
    let mut name = String::new();
    for &c in input.iter().take(40) {
        if !(c.is_ascii_alphanumeric() || c == ';') {
            break;
        }
        name.push(c);
        let i = ENTITIES.partition_point(|(k, _)| *k < name.as_str());
        match ENTITIES.get(i) {
            Some(e) if e.0 == name => best = Some(*e),
            Some(e) if e.0.starts_with(&name) => {}
            _ => break,
        }
    }
    best
}

fn numeric_char_ref(code: u32) -> char {
    // Windows-1252 remapping table from the "numeric character reference end state".
    const C1: [u32; 32] = [
        0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0,
        0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
        0x0153, 0, 0x017E, 0x0178,
    ];
    let code = match code {
        0 => return REPLACEMENT,
        0x80..=0x9f if C1[code as usize - 0x80] != 0 => C1[code as usize - 0x80],
        c => c,
    };
    // Surrogates and out-of-range values are not `char`s.
    char::from_u32(code).unwrap_or(REPLACEMENT)
}
