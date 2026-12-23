//! The values of the grid properties (CSS Grid 2 §7 and §8).

use crate::cssom::{self, quoted, serialize};
use crate::style::*;
use crate::tokenizer::{tokenize, Token};
use crate::parser::block_end;
use crate::values::Cursor as Cur;
use crate::{Lp, Size};
use std::rc::Rc;

/// The repeated tracks of a list are cut off here, which keeps hostile style
/// sheets from exhausting memory.
const MOST: usize = 10_000;

fn is_negative(t: Option<&Token>) -> bool {
    matches!(t, Some(Token::Number(n) | Token::Percentage(n) | Token::Dimension(n, _)) if *n < 0.0)
}

/// A length or percentage that is not negative.
fn length(c: &mut Cur) -> Option<Lp> {
    if is_negative(c.peek()) {
        return None;
    }
    c.lp().map(|l| if l.has_pct() { l } else { Lp::px(l.resolve(0.0).max(0.0)) })
}

fn breadth(c: &mut Cur) -> Option<Size> {
    for (name, size) in [("auto", Size::Auto), ("min-content", Size::MinContent), ("max-content", Size::MaxContent)] {
        if c.eat_ident(name) {
            return Some(size);
        }
    }
    length(c).map(Size::Lp)
}

fn flex(c: &mut Cur) -> Option<Track> {
    match c.peek()? {
        Token::Dimension(v, u) if u.eq_ignore_ascii_case("fr") && *v >= 0.0 => {
            c.bump();
            Some(Track::Fr(*v))
        }
        _ => None,
    }
}

/// A `<track-size>`.
pub(crate) fn track(c: &mut Cur) -> Option<Track> {
    if let Some(mut a) = c.function("minmax") {
        let min = breadth(&mut a)?;
        a.eat(&Token::Comma).then_some(())?;
        let max = flex(&mut a).or_else(|| breadth(&mut a).map(Track::Size))?;
        return a.done().then(|| Track::MinMax(min, Box::new(max)));
    }
    if let Some(mut a) = c.function("fit-content") {
        let l = length(&mut a)?;
        return a.done().then_some(Track::Fit(l));
    }
    flex(c).or_else(|| breadth(c).map(Track::Size))
}

/// The tracks that `grid-auto-columns` and `grid-auto-rows` repeat.
pub(crate) fn auto_tracks(c: &mut Cur) -> Option<Rc<[Track]>> {
    let mut out = vec![track(c)?];
    while !c.done() {
        out.push(track(c)?);
    }
    Some(out.into())
}

/// Whether a name can be that of a line.
fn is_name(n: &str) -> bool {
    !cssom::is_reserved(n) && !["auto", "span"].iter().any(|k| n.eq_ignore_ascii_case(k))
}

/// `[a b]`.
fn names(c: &mut Cur) -> Option<Rc<[Rc<str>]>> {
    if c.peek() != Some(&Token::OpenSquare) {
        return None;
    }
    let mut a = c.enter()?;
    let mut out: Vec<Rc<str>> = Vec::new();
    while let Some(t) = a.bump() {
        match t {
            Token::Ident(n) if is_name(n) => out.push(n.clone()),
            _ => return None,
        }
    }
    Some(out.into())
}

/// Whether the size of a track is known without its content.
fn is_fixed(t: &Track) -> bool {
    match t {
        Track::Size(s) => matches!(s, Size::Lp(_)),
        Track::MinMax(a, b) => matches!(a, Size::Lp(_)) || matches!(**b, Track::Size(Size::Lp(_))),
        Track::Fr(_) | Track::Fit(_) => false,
    }
}

/// The list of `grid-template-columns` or `grid-template-rows`.
pub(crate) fn track_list(c: &mut Cur) -> Option<Rc<[TrackItem]>> {
    if c.eat_ident("none") {
        return Some(Rc::new([]));
    }
    let subgrid = c.eat_ident("subgrid");
    let mut out = if subgrid { vec![TrackItem::Subgrid] } else { Vec::new() };
    let (mut fills, mut loose) = (0, false);
    items(c, subgrid, false, &mut out)?;
    for i in &out {
        match i {
            TrackItem::Repeat(Times::Count(_), l) => loose |= l.iter().any(|i| matches!(i, TrackItem::Track(t) if !is_fixed(t))),
            TrackItem::Repeat(times, _) => {
                fills += 1;
                if subgrid && *times == Times::Fit {
                    return None;
                }
            }
            TrackItem::Track(t) => loose |= !is_fixed(t),
            _ => {}
        }
    }
    let has_track = subgrid || out.iter().any(|i| !matches!(i, TrackItem::Names(_)));
    // Automatic repetition has to know the size of the other tracks.
    (has_track && (fills == 0 || fills == 1 && !loose)).then(|| out.into())
}

fn items(c: &mut Cur, subgrid: bool, inner: bool, out: &mut Vec<TrackItem>) -> Option<()> {
    let mut named = false;
    while let Some(t) = c.peek() {
        if *t == Token::Delim('/') {
            break;
        }
        if *t == Token::OpenSquare {
            let n = names(c)?;
            if !subgrid && std::mem::replace(&mut named, true) {
                return None;
            }
            if subgrid || !n.is_empty() {
                out.push(TrackItem::Names(n));
            }
            continue;
        }
        named = false;
        if let Some(mut a) = c.function("repeat").filter(|_| !inner) {
            let times = if a.eat_ident("auto-fill") {
                Times::Fill
            } else if a.eat_ident("auto-fit") {
                Times::Fit
            } else {
                let literal = !matches!(a.peek(), Some(Token::Function(_)));
                let n = a.integer()?;
                if literal && n < 1 {
                    return None;
                }
                Times::Count(n.max(1) as u32)
            };
            a.eat(&Token::Comma).then_some(())?;
            let mut l = Vec::new();
            items(&mut a, subgrid, true, &mut l)?;
            let real = |i: &TrackItem| subgrid || matches!(i, TrackItem::Track(_));
            if !a.done() || !l.iter().any(real) {
                return None;
            }
            out.push(TrackItem::Repeat(times, l.into()));
            continue;
        }
        if subgrid {
            return None;
        }
        out.push(TrackItem::Track(track(c)?));
    }
    Some(())
}

/// Leaves out the repetition: each track with the names before it, for some
/// number of automatic repetitions. The names after the last track come at
/// the end, and the flag says which tracks come from `auto-fit`.
pub fn unfold(list: &[TrackItem], fill: usize) -> (Vec<(Track, bool)>, Vec<Vec<Rc<str>>>) {
    fn walk(l: &[TrackItem], fill: usize, fit: bool, tracks: &mut Vec<(Track, bool)>, lines: &mut Vec<Vec<Rc<str>>>) {
        for i in l {
            match i {
                TrackItem::Track(t) => {
                    tracks.push((t.clone(), fit));
                    lines.push(Vec::new());
                }
                TrackItem::Names(n) => lines.last_mut().expect("one more line than tracks").extend(n.iter().cloned()),
                TrackItem::Repeat(times, l) => {
                    let n = if let Times::Count(n) = times { *n as usize } else { fill };
                    for _ in 0..n {
                        if tracks.len() >= MOST {
                            break;
                        }
                        walk(l, fill, *times == Times::Fit, tracks, lines);
                    }
                }
                TrackItem::Subgrid => {}
            }
        }
    }
    let (mut tracks, mut lines) = (Vec::new(), vec![Vec::new()]);
    walk(list, fill, false, &mut tracks, &mut lines);
    (tracks, lines)
}

/// The names of the lines of a subgrid with some number of tracks.
pub fn subgrid_names(list: &[TrackItem], tracks: usize) -> Vec<Vec<Rc<str>>> {
    let count = |l: &[TrackItem]| l.iter().filter(|i| matches!(i, TrackItem::Names(_))).count();
    let (mut own, mut each) = (0, 1);
    for i in list {
        match i {
            TrackItem::Names(_) => own += 1,
            TrackItem::Repeat(Times::Count(n), l) => own += *n as usize * count(l),
            TrackItem::Repeat(_, l) => each = count(l).max(1),
            _ => {}
        }
    }
    let fill = (tracks + 1).saturating_sub(own) / each;
    let mut out: Vec<Vec<Rc<str>>> = Vec::new();
    for i in list {
        match i {
            TrackItem::Names(n) => out.push(n.to_vec()),
            TrackItem::Repeat(times, l) => {
                let n = if let Times::Count(n) = times { *n as usize } else { fill };
                for _ in 0..n {
                    if out.len() > tracks {
                        break;
                    }
                    out.extend(l.iter().filter_map(|i| if let TrackItem::Names(n) = i { Some(n.to_vec()) } else { None }));
                }
            }
            _ => {}
        }
    }
    out.resize(tracks + 1, Vec::new());
    out
}

/// A `<grid-line>`.
pub(crate) fn line(c: &mut Cur) -> Option<GridLine> {
    if c.eat_ident("auto") {
        return Some(GridLine::Auto);
    }
    let (mut span, mut number, mut name, mut literal) = (0, None, None::<Rc<str>>, true);
    // `span` comes first or last, not in between.
    let mut order = Vec::new();
    while let Some(t) = c.peek() {
        if *t == Token::Delim('/') {
            break;
        }
        match t {
            Token::Ident(n) if n.eq_ignore_ascii_case("span") => {
                c.bump();
                span += 1;
                order.push(true);
            }
            Token::Ident(n) if is_name(n) && name.is_none() => {
                c.bump();
                name = Some(n.clone());
                order.push(false);
            }
            _ if number.is_none() => {
                literal = !matches!(t, Token::Function(_));
                number = Some(c.integer()?);
                order.push(false);
            }
            _ => return None,
        }
    }
    if span > 1 || order.len() == 3 && order[1] {
        return None;
    }
    if span == 1 {
        if number.is_none() && name.is_none() || literal && number.is_some_and(|n| n < 1) {
            return None;
        }
        return Some(GridLine::Span(number.unwrap_or(1).max(1) as u32, name));
    }
    match (number, name) {
        (Some(0), _) if literal => None,
        (Some(n), name) => Some(GridLine::Line(if n == 0 { 1 } else { n }, name)),
        (None, Some(n)) => Some(GridLine::Name(n)),
        (None, None) => None,
    }
}

/// The optional `/ <grid-line>` part; an omitted end repeats a named start.
pub(crate) fn line_end(c: &mut Cur, start: &GridLine) -> Option<GridLine> {
    if c.eat(&Token::Delim('/')) {
        return line(c);
    }
    Some(match start {
        GridLine::Name(n) => GridLine::Name(n.clone()),
        _ => GridLine::Auto,
    })
}

/// One string of `grid-template-areas`.
fn area_row(s: &str) -> Option<Vec<Rc<str>>> {
    let mut out: Vec<Rc<str>> = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_whitespace() {
            chars.next();
        } else if c == '.' {
            while chars.next_if_eq(&'.').is_some() {}
            out.push(".".into());
        } else {
            let mut n = String::new();
            while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || *c >= '\u{80}') {
                n.push(c);
            }
            if n.is_empty() {
                return None;
            }
            out.push(n.into());
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The rectangle of a named area: row start and end, column start and end.
pub type Area = (Rc<str>, usize, usize, usize, usize);

/// Where the named areas are, or nothing if one is not a rectangle.
pub fn areas(rows: &[Vec<Rc<str>>]) -> Option<Vec<Area>> {
    let mut out: Vec<Area> = Vec::new();
    for (r, line) in rows.iter().enumerate() {
        for (c, name) in line.iter().enumerate().filter(|n| &**n.1 != ".") {
            match out.iter_mut().find(|a| a.0 == *name) {
                Some(a) => (a.1, a.2, a.3, a.4) = (a.1.min(r), a.2.max(r + 1), a.3.min(c), a.4.max(c + 1)),
                None => out.push((name.clone(), r, r + 1, c, c + 1)),
            }
        }
    }
    let full = |a: &Area| rows[a.1..a.2].iter().all(|l| l.get(a.3..a.4).is_some_and(|l| l.iter().all(|n| *n == a.0)));
    out.iter().all(full).then_some(out)
}

pub(crate) fn template_areas(c: &mut Cur) -> Option<Rc<[Vec<Rc<str>>]>> {
    if c.eat_ident("none") {
        return Some(Rc::new([]));
    }
    let mut rows = Vec::new();
    while let Some(Token::String(r)) = c.peek() {
        rows.push(area_row(r)?);
        c.bump();
    }
    let sound = !rows.is_empty() && rows.iter().all(|r| r.len() == rows[0].len()) && areas(&rows).is_some();
    sound.then(|| rows.into())
}

/// `grid-auto-flow`: by column, and dense.
pub(crate) fn auto_flow(c: &mut Cur) -> Option<(bool, bool)> {
    let (mut way, mut dense) = (None, false);
    while !c.done() {
        match c.ident()?.as_str() {
            "row" if way.is_none() => way = Some(false),
            "column" if way.is_none() => way = Some(true),
            "dense" if !dense => dense = true,
            _ => return None,
        }
    }
    Some((way.unwrap_or(false), dense))
}

// ---- shorthands -------------------------------------------------------

fn word(s: &str) -> Token {
    Token::Ident(s.into())
}

/// The tokens for the longhands of `grid-template`.
fn template(value: &[Token]) -> Option<[Vec<Token>; 3]> {
    let none = || vec![word("none")];
    let c = &mut Cur::new(value, Default::default());
    if c.eat_ident("none") && c.done() {
        return Some([none(), none(), none()]);
    }
    let mut c = Cur::new(value, Default::default());
    let mut end = 0;
    // Anything but a list of tracks before the first string means areas.
    let mut has_areas = false;
    while end < value.len() && value[end] != Token::Delim('/') {
        has_areas |= matches!(value[end], Token::String(_));
        end = if value[end].closer().is_some() { block_end(value, end) + 1 } else { end + 1 };
    }
    let end = end.min(value.len());
    if !has_areas {
        track_list(&mut c)?;
        c.eat(&Token::Delim('/')).then_some(())?;
        let start = c.i;
        track_list(&mut c)?;
        return c.done().then(|| [value[..end].to_vec(), value[start..].to_vec(), none()]);
    }
    let (mut rows, mut areas) = (Vec::new(), Vec::new());
    let mut lines: Vec<Rc<str>> = Vec::new();
    let flush = |lines: &mut Vec<Rc<str>>, rows: &mut Vec<Token>| {
        if !lines.is_empty() {
            rows.push(Token::OpenSquare);
            for n in lines.drain(..) {
                rows.extend([Token::Ident(n), Token::Whitespace]);
            }
            rows.extend([Token::CloseSquare, Token::Whitespace]);
        }
    };
    while c.i < end {
        if c.peek() == Some(&Token::OpenSquare) {
            lines.extend(names(&mut c)?.iter().cloned());
        }
        flush(&mut lines, &mut rows);
        let Some(Token::String(s)) = c.peek() else { return None };
        areas.extend([Token::String(s.clone()), Token::Whitespace]);
        c.bump();
        let start = c.i;
        if c.peek().is_some_and(|t| !matches!(t, Token::String(_) | Token::OpenSquare | Token::Delim('/'))) {
            track(&mut c)?;
            rows.extend_from_slice(&value[start..c.i]);
        } else {
            rows.push(word("auto"));
        }
        rows.push(Token::Whitespace);
        if let Some(n) = names(&mut c) {
            lines.extend(n.iter().cloned());
        }
        // The names after the last row.
        if c.i >= end {
            flush(&mut lines, &mut rows);
        }
    }
    template_areas(&mut Cur::new(&areas, Default::default()))?;
    let columns = if c.eat(&Token::Delim('/')) {
        let start = c.i;
        let l = track_list(&mut c)?;
        if !c.done() || l.is_empty() || l.iter().any(|i| matches!(i, TrackItem::Repeat(..) | TrackItem::Subgrid)) {
            return None;
        }
        value[start..].to_vec()
    } else {
        none()
    };
    Some([rows, columns, areas])
}

/// What `grid` and `grid-template` set their longhands to: the rows, columns
/// and areas of the template, the flow, and the automatic rows and columns.
pub(crate) fn longhands(name: &str, value: &[Token]) -> Option<Vec<Vec<Token>>> {
    let initial = [vec![word("row")], vec![word("auto")], vec![word("auto")]];
    if let Some(t) = template(value) {
        let mut t = t.to_vec();
        if name == "grid" {
            t.extend(initial);
        }
        return Some(t);
    }
    if name != "grid" {
        return None;
    }
    let slash = {
        let mut i = 0;
        while i < value.len() && value[i] != Token::Delim('/') {
            i = if value[i].closer().is_some() { block_end(value, i) + 1 } else { i + 1 };
        }
        i
    };
    let (front, back) = (value.get(..slash)?, value.get(slash + 1..)?);
    // `auto-flow && dense?`, then the tracks.
    let flow = |t: &[Token], way: &str| -> Option<(Vec<Token>, Vec<Token>)> {
        let mut c = Cur::new(t, Default::default());
        let mut dense = c.eat_ident("dense");
        c.eat_ident("auto-flow").then_some(())?;
        dense |= !dense && c.eat_ident("dense");
        let mut out = vec![word(way)];
        if dense {
            out.extend([Token::Whitespace, word("dense")]);
        }
        let start = c.i;
        if c.done() {
            return Some((out, vec![word("auto")]));
        }
        auto_tracks(&mut c)?;
        Some((out, t[start..].to_vec()))
    };
    let list = |t: &[Token]| {
        let mut c = Cur::new(t, Default::default());
        track_list(&mut c)?;
        c.done().then(|| t.to_vec())
    };
    let none = vec![word("none")];
    let [_, auto, _] = initial;
    if let Some((flow, tracks)) = flow(front, "row") {
        return Some(vec![none.clone(), list(back)?, none, flow, tracks, auto]);
    }
    let (flow, tracks) = flow(back, "column")?;
    Some(vec![list(front)?, none.clone(), none, flow, auto, tracks])
}

/// `grid-template` or `grid` from the text of its longhands, or nothing if
/// it cannot express them.
pub(crate) fn compose(name: &str, v: &[&str]) -> String {
    let none = |s: &str| matches!(s, "none" | "initial");
    let auto = |s: &str| matches!(s, "auto" | "initial");
    if name == "grid" {
        let [rows, columns, areas, flow, auto_rows, auto_columns] = v else { return String::new() };
        if matches!(*flow, "row" | "initial") && auto(auto_rows) && auto(auto_columns) {
            return compose("grid-template", &v[..3]);
        }
        if !none(areas) {
            return String::new();
        }
        let part = |tracks: &str| {
            let dense = if flow.contains("dense") { " dense" } else { "" };
            format!("auto-flow{dense}{}", if auto(tracks) { String::new() } else { format!(" {tracks}") })
        };
        let or_none = |s: &str| if none(s) { "none".to_string() } else { s.to_string() };
        return if flow.contains("column") {
            if !none(columns) || !auto(auto_rows) { String::new() } else { format!("{} / {}", or_none(rows), part(auto_columns)) }
        } else if !none(rows) || !auto(auto_columns) {
            String::new()
        } else {
            format!("{} / {}", part(auto_rows), or_none(columns))
        };
    }
    let [rows, columns, areas] = v else { return String::new() };
    if none(areas) {
        return match (none(rows), none(columns)) {
            (true, true) => "none".into(),
            (true, false) => format!("none / {columns}"),
            (false, true) => format!("{rows} / none"),
            _ => format!("{rows} / {columns}"),
        };
    }
    let (rows, columns_t, areas) = (tokenize(rows), tokenize(columns), tokenize(areas));
    let strings: Vec<&Token> = areas.iter().filter(|t| matches!(t, Token::String(_))).collect();
    let repeats = |t: &[Token]| t.iter().any(|t| matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("repeat")) || t.is_ident("subgrid"));
    if repeats(&rows) || repeats(&columns_t) {
        return String::new();
    }
    let mut c = Cur::new(&rows, Default::default());
    let mut out: Vec<String> = Vec::new();
    for s in strings {
        if c.peek() == Some(&Token::OpenSquare) {
            let start = c.i;
            c.enter();
            out.push(specified_tracks(&rows[start..c.i]));
        }
        out.push(serialize("grid-template-areas", std::slice::from_ref(s)));
        let start = c.i;
        if track(&mut c).is_none() {
            return String::new();
        }
        let t = specified_tracks(&rows[start..c.i]);
        if t != "auto" {
            out.push(t);
        }
    }
    if !c.done() {
        if c.peek() != Some(&Token::OpenSquare) {
            return String::new();
        }
        let start = c.i;
        c.enter();
        out.push(specified_tracks(&rows[start..c.i]));
        if !c.done() {
            return String::new();
        }
    }
    let rows = out.join(" ");
    if none(columns) { rows } else { format!("{rows} / {columns}") }
}

// ---- as text ----------------------------------------------------------

/// The text of a declared value, or nothing for other properties.
pub(crate) fn specified(name: &str, value: &[Token]) -> Option<String> {
    match name {
        "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows" => Some(specified_tracks(value)),
        "grid-template-areas" => {
            let c = &mut Cur::new(value, Default::default());
            template_areas(c).filter(|_| c.done()).map(|a| areas_text(&a))
        }
        "grid-auto-flow" => {
            let c = &mut Cur::new(value, Default::default());
            auto_flow(c).map(|f| flow_text(f).to_string())
        }
        "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => Some(specified_line(value)),
        _ => None,
    }
}

/// Splits at whitespace outside of blocks.
fn parts(t: &[Token]) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let start = i;
        i = if t[i].closer().is_some() { block_end(t, i) + 1 } else { i + 1 };
        if t[start] != Token::Whitespace {
            out.push(&t[start..i.min(t.len())]);
        }
    }
    out
}

fn specified_tracks(t: &[Token]) -> String {
    let words = parts(t);
    let subgrid = words.first().is_some_and(|w| w[0].is_ident("subgrid"));
    list_text(t, subgrid)
}

fn list_text(t: &[Token], subgrid: bool) -> String {
    let inner = |w: &[Token]| -> Vec<Token> {
        let end = block_end(w, 0).min(w.len());
        w[1..end].to_vec()
    };
    let one = |w: &&[Token]| match &w[0] {
        Token::OpenSquare => {
            let n: Vec<String> = inner(w).iter().filter_map(|t| if let Token::Ident(n) = t { Some(cssom::escape(n)) } else { None }).collect();
            (subgrid || !n.is_empty()).then(|| format!("[{}]", n.join(" ")))
        }
        Token::Function(f) if ["repeat", "minmax", "fit-content"].iter().any(|k| f.eq_ignore_ascii_case(k)) => {
            let t = inner(w);
            let mut args: Vec<String> = Vec::new();
            for a in crate::selector::split_commas(&t) {
                args.push(list_text(a, subgrid));
            }
            Some(format!("{}({})", f.to_ascii_lowercase(), args.join(", ")))
        }
        Token::Number(n) if *n != 0.0 => Some(cssom::num(*n)),
        Token::Ident(i) => Some(i.to_ascii_lowercase()),
        _ => Some(serialize("width", w)),
    };
    parts(t).iter().filter_map(one).collect::<Vec<_>>().join(" ")
}

fn specified_line(t: &[Token]) -> String {
    let (mut span, mut number, mut name) = (false, None, None);
    for w in parts(t) {
        match w {
            [Token::Ident(i)] if i.eq_ignore_ascii_case("span") => span = true,
            [Token::Ident(i)] if i.eq_ignore_ascii_case("auto") => return "auto".into(),
            [Token::Ident(i)] => name = Some(cssom::escape(i)),
            w => number = Some(serialize("order", w)),
        }
    }
    if span && name.is_some() && number.as_deref() == Some("1") {
        number = None;
    }
    let span = span.then(|| "span".to_string());
    [span, number, name].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

fn flow_text((column, dense): (bool, bool)) -> &'static str {
    match (column, dense) {
        (false, false) => "row",
        (false, true) => "dense",
        (true, false) => "column",
        (true, true) => "column dense",
    }
}

fn areas_text(a: &[Vec<Rc<str>>]) -> String {
    if a.is_empty() {
        return "none".into();
    }
    a.iter().map(|r| quoted(&r.join(" "))).collect::<Vec<_>>().join(" ")
}

pub(crate) fn track_text(t: &Track) -> String {
    match t {
        Track::Size(s) => cssom::size(s, "auto"),
        Track::Fr(f) => cssom::num(*f) + "fr",
        Track::MinMax(a, b) => format!("minmax({}, {})", cssom::size(a, "auto"), track_text(b)),
        Track::Fit(l) => format!("fit-content({})", cssom::size(&Size::Lp(l.clone()), "")),
    }
}

/// `[a b]`.
pub fn names_text(n: &[Rc<str>]) -> String {
    format!("[{}]", n.iter().map(|n| cssom::escape(n)).collect::<Vec<_>>().join(" "))
}

fn tracks_text(l: &[TrackItem]) -> String {
    let one = |t: &TrackItem| match t {
        TrackItem::Track(t) => track_text(t),
        TrackItem::Names(n) => names_text(n),
        TrackItem::Subgrid => "subgrid".into(),
        TrackItem::Repeat(times, l) => {
            let times = match times {
                Times::Count(n) => n.to_string(),
                Times::Fill => "auto-fill".into(),
                Times::Fit => "auto-fit".into(),
            };
            format!("repeat({times}, {})", tracks_text(l))
        }
    };
    if l.is_empty() { "none".into() } else { l.iter().map(one).collect::<Vec<_>>().join(" ") }
}

fn line_text(l: &GridLine) -> String {
    let named = |n: &Option<Rc<str>>| n.as_ref().map(|n| cssom::escape(n));
    match l {
        GridLine::Auto => "auto".into(),
        GridLine::Name(n) => cssom::escape(n),
        GridLine::Line(k, n) => named(n).map_or(k.to_string(), |n| format!("{k} {n}")),
        GridLine::Span(1, Some(n)) => format!("span {}", cssom::escape(n)),
        GridLine::Span(k, n) => named(n).map_or(format!("span {k}"), |n| format!("span {k} {n}")),
    }
}

/// The computed value of a grid property, or nothing for others.
pub(crate) fn computed(s: &ComputedStyle, name: &str) -> Option<String> {
    let list = |l: &[Track]| l.iter().map(track_text).collect::<Vec<_>>().join(" ");
    Some(match name {
        "grid-template-columns" => tracks_text(&s.grid_columns),
        "grid-template-rows" => tracks_text(&s.grid_rows),
        "grid-template-areas" => areas_text(&s.grid_areas),
        "grid-auto-columns" => list(&s.grid_auto_columns),
        "grid-auto-rows" => list(&s.grid_auto_rows),
        "grid-auto-flow" => flow_text(s.grid_auto_flow).into(),
        "grid-row-start" => line_text(&s.grid_placement[0]),
        "grid-column-start" => line_text(&s.grid_placement[1]),
        "grid-row-end" => line_text(&s.grid_placement[2]),
        "grid-column-end" => line_text(&s.grid_placement[3]),
        _ => return None,
    })
}

// ---- interpolation ----------------------------------------------------

/// Two lists of the same shape combined, `mix` being for sizes.
pub(crate) fn combine(
    x: &[TrackItem],
    y: &[TrackItem],
    (a, b): (f32, f32),
    mix: &dyn Fn(&Size, &Size) -> Option<Size>,
) -> Option<Rc<[TrackItem]>> {
    let real = |l: &[TrackItem]| l.iter().filter(|i| !matches!(i, TrackItem::Names(_))).cloned().collect::<Vec<_>>();
    let (p, q) = (real(x), real(y));
    if p.len() != q.len() || p.is_empty() {
        return None;
    }
    let first = a > b;
    fn track(x: &Track, y: &Track, (a, b): (f32, f32), mix: &dyn Fn(&Size, &Size) -> Option<Size>) -> Track {
        let or = |t: Option<Track>| t.unwrap_or_else(|| if a > b { x.clone() } else { y.clone() });
        // Sizes stay in their range.
        let mix = |x: &Size, y: &Size| {
            mix(x, y).map(|s| match s {
                Size::Lp(l) if !l.has_pct() => Size::Lp(Lp::px(l.resolve(0.0).max(0.0))),
                s => s,
            })
        };
        let either = |x: &Size, y: &Size| mix(x, y).unwrap_or_else(|| if a > b { x.clone() } else { y.clone() });
        match (x, y) {
            (Track::Size(p), Track::Size(q)) => or(mix(p, q).map(Track::Size)),
            (Track::Fr(p), Track::Fr(q)) => Track::Fr((p * a + q * b).max(0.0)),
            (Track::Fit(p), Track::Fit(q)) => or(match mix(&Size::Lp(p.clone()), &Size::Lp(q.clone())) {
                Some(Size::Lp(l)) => Some(Track::Fit(l)),
                _ => None,
            }),
            (Track::MinMax(p, m), Track::MinMax(q, n)) => Track::MinMax(either(p, q), Box::new(track(m, n, (a, b), &mix))),
            _ => or(None),
        }
    }
    let mut out = Vec::new();
    for (p, q) in p.iter().zip(&q) {
        out.push(match (p, q) {
            (TrackItem::Track(p), TrackItem::Track(q)) => TrackItem::Track(track(p, q, (a, b), mix)),
            (TrackItem::Repeat(s @ Times::Count(m), k), TrackItem::Repeat(Times::Count(n), l)) if m == n => {
                TrackItem::Repeat(s.clone(), combine(k, l, (a, b), mix)?)
            }
            _ => return None,
        });
    }
    // The names are those of one of them.
    let mut tracks = out.into_iter();
    let from = if first { x } else { y };
    from.iter().map(|i| if matches!(i, TrackItem::Names(_)) { Some(i.clone()) } else { tracks.next() }).collect()
}
