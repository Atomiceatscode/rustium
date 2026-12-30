//! The interfaces of HTML elements (HTML Standard §4). What can be built on
//! top of these is in `boot.js`.

use super::classes as c;
use super::collection::*;
use super::*;
use crate::forms;
use crate::interact;
use rustium_css::style::Display;
use rustium_dom::{Element, BLANK, SOFT_CHECK};
use rustium_url::Part;
use Reflect::*;

/// The rules for parsing integers (§2.3.4.1).
pub(crate) fn parse_int(s: &str) -> Option<i32> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let n = digits[..end].parse::<i64>().ok()?;
    i32::try_from(if s.starts_with('-') { -n } else { n }).ok()
}
/// The same where numbers that are too large count as the largest.
pub(crate) fn parse_whole(s: &str) -> Option<i32> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let n = digits[..end].parse().unwrap_or(i64::MAX);
    Some((if s.starts_with('-') { -n } else { n }).clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}
/// The rules for parsing floating-point numbers (§2.3.4.3).
pub(crate) fn parse_float(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let b = s.as_bytes();
    let mut i = matches!(b.first(), Some(b'-' | b'+')) as usize;
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let start = i;
    i = digits(i);
    if b.get(i) == Some(&b'.') && (i > start || b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
        i = digits(i + 1);
    }
    if i == start {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let sign = matches!(b.get(i + 1), Some(b'-' | b'+')) as usize;
        let end = digits(i + 1 + sign);
        if end > i + 1 + sign {
            i = end;
        }
    }
    s[..i].parse().ok()
}

fn is(core: &Core, n: NodeId, name: &str) -> bool {
    core.doc.is_html(n, name)
}
/// An element that has to be of a certain kind.
fn html(vm: &mut Vm, this: Value, names: &[&str]) -> Res<NodeId> {
    let n = element(vm, this)?;
    if !names.iter().any(|x| is(core(vm), n, x)) {
        return Err(illegal(vm));
    }
    Ok(n)
}

// ---- forms -------------------------------------------------------------

/// The controls that `form.elements` lists.
pub(crate) fn form_elements(core: &Core, form: NodeId) -> Vec<NodeId> {
    let doc = &core.doc;
    let names = ["button", "fieldset", "input", "object", "output", "select", "textarea"];
    const KEY: &str = "\u{1}controls";
    if let Some(l) = doc.found(form, false, KEY) {
        return l;
    }
    // Elements of scripts become controls without a change to the document.
    let mut steady = true;
    let list: Vec<NodeId> = doc
        .around(form)
        .into_iter()
        .filter(|&n| {
            steady &= !doc.element(n).is_some_and(|e| e.name.contains('-'));
            doc.element(n).is_some_and(|e| {
                (is_face(e) || names.iter().any(|x| e.is_html(x)))
                    && !(e.name == "input" && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")))
            }) && forms::form_of(doc, n) == Some(form)
        })
        .collect();
    if steady {
        doc.remember(form, false, KEY, &list);
    }
    list
}

pub(crate) fn set_checked(core: &mut Core, n: NodeId, on: bool) {
    forms::check(&mut core.doc, n, on);
    if forms::input_type(&core.doc, n) == "radio" {
        // Others are no longer checked then.
        core.mark(crate::core::Dirty::Style);
    } else {
        core.control_changed(n);
    }
}

fn select_of(core: &Core, option: NodeId) -> Option<NodeId> {
    core.doc.select_around(core.doc.parent(option)?)
}
pub(crate) fn selected_index(core: &Core, select: NodeId) -> i32 {
    let options = core.doc.options(select);
    let first = core.doc.chosen_options(select).first().copied();
    first.and_then(|s| options.iter().position(|&o| o == s)).map_or(-1, |i| i as i32)
}
fn put_selected(core: &mut Core, option: NodeId, on: bool) {
    if let Some(e) = core.doc.element_mut(option) {
        e.state.checked = Some(on);
        e.state.soft &= !SOFT_CHECK;
    }
}
pub(crate) fn select_index(core: &mut Core, select: NodeId, i: i32) {
    let options = core.doc.options(select);
    let blank = !(0..options.len() as i32).contains(&i);
    for (k, o) in options.into_iter().enumerate() {
        put_selected(core, o, k as i32 == i);
    }
    if let Some(e) = core.doc.element_mut(select) {
        e.state.soft = e.state.soft & !BLANK | if blank { BLANK } else { 0 };
    }
    core.mark(crate::core::Dirty::Style);
}
fn option_value(core: &Core, o: NodeId) -> String {
    core.doc.option_value(o)
}
fn option_text(core: &Core, o: NodeId) -> String {
    core.doc.option_text(o)
}

/// What an attribute of an input, option or select changes about its state.
pub(crate) fn control_changed(core: &mut Core, n: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
    let doc = &mut core.doc;
    let Some(e) = doc.element(n).filter(|e| e.ns == Namespace::Html) else { return };
    let (soft, had, has) = (e.state.soft, old.is_some(), new.is_some());
    let undecided = e.state.checked.is_none() || soft & SOFT_CHECK != 0;
    match (e.name.as_str(), name) {
        ("option", "selected") if had != has && undecided => {
            let select = doc.parent(n).and_then(|p| doc.select_around(p));
            if let Some(e) = doc.element_mut(n) {
                e.state.checked = Some(has);
                e.state.soft |= SOFT_CHECK;
            }
            if let Some(s) = select {
                if has {
                    forms::single_option(doc, s, Some(n));
                } else {
                    forms::unblank(doc, s);
                }
            }
        }
        ("select", "multiple" | "size") if name == "size" || had != has => {
            let small = doc.attr(n, "size").and_then(parse_int).unwrap_or(1) <= 1;
            if name == "multiple" && has && small && soft & BLANK == 0 {
                // What the drop-down showed by itself stays chosen.
                let options = doc.options(n);
                if !options.iter().any(|&o| doc.is_checked(o)) {
                    let first = options.into_iter().find(|&o| !doc.option_disabled(o));
                    if let Some(e) = first.and_then(|o| doc.element_mut(o)) {
                        e.state.checked = Some(true);
                        e.state.soft |= SOFT_CHECK;
                    }
                }
            }
            // Of several, the first stays chosen.
            let keep = doc.options(n).into_iter().find(|&o| doc.is_checked(o)).filter(|_| name == "multiple" && !has);
            forms::single_option(doc, n, keep);
            core.fit_picker(n, false);
        }
        ("input", "checked") if had != has && undecided => {
            if let Some(e) = doc.element_mut(n) {
                e.state.checked = None;
                e.state.soft &= !SOFT_CHECK;
            }
            if has {
                forms::regroup(doc, n);
            }
        }
        ("input", "name" | "form") if doc.is_checked(n) => forms::regroup(doc, n),
        ("input", "type") => type_changed(core, n, old),
        _ => {}
    }
}
/// An input became one of another type (§4.10.5).
fn type_changed(core: &mut Core, n: NodeId, old: Option<&str>) {
    let known = |t: String| if KNOWN_TYPES.contains(&t.as_str()) { t } else { "text".to_string() };
    let was = known(old.unwrap_or("text").to_ascii_lowercase());
    let is = known(forms::input_type(&core.doc, n));
    if was == is {
        return;
    }
    let raw = core.doc.control_value(n);
    let (from, to) = (value_mode(&was), value_mode(&is));
    let Some(e) = core.doc.element(n) else { return };
    let shown = if from == Mode::Value { sanitize(e, &was, &raw) } else { String::new() };
    if from == Mode::Value && !shown.is_empty() && matches!(to, Mode::Default | Mode::On) {
        core.set_attribute(n, "value", &shown);
    }
    let Some(e) = core.doc.element_mut(n) else { return };
    // A value that nobody has set follows the attribute.
    let keep = e.state.value.is_some() && from == Mode::Value && to == Mode::Value;
    let value = keep.then(|| sanitize(e, &is, &shown));
    let end = node::units(&sanitize(e, &is, value.as_deref().unwrap_or(&raw)));
    e.state.value = value;
    let s = e.state.selection;
    e.state.selection = if selects(&was) { (s.0.min(end), s.1.min(end), s.2) } else { (0, 0, 0) };
    if is == "radio" && core.doc.is_checked(n) {
        forms::regroup(&mut core.doc, n);
        core.mark(crate::core::Dirty::Style);
    }
    core.control_changed(n);
}
/// Whether text in an input of a type can be selected by scripts.
fn selects(ty: &str) -> bool {
    matches!(ty, "text" | "search" | "url" | "tel" | "password") || !KNOWN_TYPES.contains(&ty)
}

pub(crate) fn set_option(vm: &mut Vm, select: NodeId, i: usize, v: Value) -> Res<()> {
    if v.is_nullish() {
        remove_option(vm, select, i as i32);
        return Ok(());
    }
    let Some(new) = as_node(vm, v).filter(|&n| is(core(vm), n, "option")) else {
        return Err(vm.type_error("The provided value is not of type 'HTMLOptionElement'."));
    };
    let count = core(vm).doc.options(select).len();
    if i > count {
        set_option_count(vm, select, i);
    }
    let core_ = core(vm);
    match core_.doc.options(select).get(i).copied() {
        Some(old) if old != new => {
            let (p, next) = (core_.doc.parent(old).unwrap_or(select), core_.doc.next_sibling(old));
            core_.remove(old);
            core_.insert(p, new, next);
        }
        Some(_) => {}
        None => core_.insert(select, new, None),
    }
    settle(vm);
    Ok(())
}
pub(crate) fn set_option_count(vm: &mut Vm, select: NodeId, n: usize) {
    let core = core(vm);
    let options = core.doc.options(select);
    for &o in options.iter().skip(n).rev() {
        core.remove(o);
    }
    if n > 100_000 || n <= options.len() {
        return settle(vm);
    }
    let all = core.doc.create(NodeData::Fragment);
    for _ in options.len()..n {
        let o = core.doc.create_element(Namespace::Html, "option", Vec::new());
        core.doc.append(all, o);
    }
    core.insert(select, all, None);
    settle(vm);
}
pub(crate) fn add_option(vm: &mut Vm, select: NodeId, args: &[Value]) -> Res {
    let new = node_arg(vm, args, 0)?;
    let before = match arg(args, 1) {
        v if v.is_nullish() => None,
        v if as_node(vm, v).is_some() => as_node(vm, v),
        v => {
            let i = vm.to_int32(v)?;
            core(vm).doc.options(select).get(i as usize).copied()
        }
    };
    let parent = before.and_then(|b| core(vm).doc.parent(b)).unwrap_or(select);
    if core(vm).doc.contains(new, parent) {
        return Err(failed(vm, "HierarchyRequestError", "The new child element contains the parent."));
    }
    core(vm).insert(parent, new, before);
    settle(vm);
    Ok(Value::Undefined)
}
pub(crate) fn remove_option(vm: &mut Vm, select: NodeId, i: i32) {
    if let Some(&o) = core(vm).doc.options(select).get(i as usize) {
        core(vm).remove(o);
        settle(vm);
    }
}

/// How the `value` of an input relates to its attribute.
#[derive(PartialEq)]
enum Mode {
    Value,
    Default,
    On,
    File,
}
fn value_mode(ty: &str) -> Mode {
    match ty {
        "hidden" | "submit" | "image" | "reset" | "button" => Mode::Default,
        "checkbox" | "radio" => Mode::On,
        "file" => Mode::File,
        _ => Mode::Value,
    }
}
/// Whether a text is a valid floating-point number (§2.3.4.3).
fn is_number(v: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (m, e) = v.split_once(['e', 'E']).map_or((v, None), |(m, e)| (m, Some(e)));
    let m = m.strip_prefix('-').unwrap_or(m);
    let whole = m.split_once('.').map_or(digits(m), |(a, b)| (a.is_empty() || digits(a)) && digits(b));
    whole && e.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e))) && v.parse::<f64>().is_ok_and(f64::is_finite)
}
/// An e-mail address with its host in ASCII.
fn ascii_host(v: &str) -> String {
    match v.split_once('@').filter(|(_, h)| !h.is_ascii()) {
        Some((name, host)) => match rustium_url::Host::parse(host, false) {
            Ok(rustium_url::Host::Domain(h)) => format!("{name}@{h}"),
            _ => v.to_string(),
        },
        None => v.to_string(),
    }
}
/// The value sanitization algorithms (§4.10.5.1).
fn sanitize(e: &Element, ty: &str, v: &str) -> String {
    let line = || v.replace(['\r', '\n'], "");
    let trimmed = |s: String| s.trim_matches(|c: char| c.is_ascii_whitespace()).to_string();
    match ty {
        "url" => trimmed(line()),
        "email" => {
            if e.attr("multiple").is_some() {
                return v.split(',').map(|p| ascii_host(p.trim())).collect::<Vec<_>>().join(",");
            }
            ascii_host(&trimmed(line()))
        }
        "number" => {
            // The user may type what is not quite right.
            let typed = e.state.flags & crate::validity::EDITED != 0;
            let v = if typed { v.trim_start_matches('+').trim_end_matches('.') } else { v };
            if is_number(v) { v.to_string() } else { String::new() }
        }
        "range" => {
            let get = |name: &str| e.attr(name).and_then(parse_float);
            let min = get("min").unwrap_or(0.0);
            let max = get("max").unwrap_or(100.0);
            let middle = if max < min { min } else { min + (max - min) / 2.0 };
            let n = parse_float(v).filter(|_| is_number(v)).unwrap_or(middle).min(max.max(min)).max(min);
            let n = match e.attr("step") {
                Some(s) if s.eq_ignore_ascii_case("any") => n,
                s => {
                    let step = s.and_then(parse_float).filter(|s| *s > 0.0).unwrap_or(1.0);
                    let r = min + ((n - min) / step).round() * step;
                    if r > max.max(min) { r - step } else { r }
                }
            };
            rustium_js::number::to_string(n)
        }
        "color" => {
            let wide = e.attr("colorspace").is_some_and(|s| s.eq_ignore_ascii_case("display-p3"));
            rustium_css::values::input_color(v, wide, e.attr("alpha").is_some())
        }
        "datetime-local" if valid_date(ty, v) => {
            // The shortest text for the same time.
            let v = v.replace(' ', "T");
            match v.rsplit_once(':').filter(|_| v.matches(':').count() == 2) {
                Some((start, s)) => {
                    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s };
                    if s == "00" { start.to_string() } else { format!("{start}:{s}") }
                }
                None => v,
            }
        }
        "date" | "month" | "week" | "time" | "datetime-local" => {
            if valid_date(ty, v) { v.to_string() } else { String::new() }
        }
        _ => line(),
    }
}
fn valid_date(ty: &str, v: &str) -> bool {
    let num = |s: &str, len: usize, lo: u32, hi: u32| {
        s.len() == len && s.bytes().all(|b| b.is_ascii_digit()) && s.parse().is_ok_and(|n: u32| (lo..=hi).contains(&n))
    };
    let month = |s: &str| {
        s.rsplit_once('-').is_some_and(|(y, m)| num(y, y.len().max(4), 1, 275_760) && num(m, 2, 1, 12))
    };
    let date = |s: &str| {
        let Some((ym, d)) = s.rsplit_once('-').filter(|(ym, _)| month(ym)) else { return false };
        let (y, m) = ym.rsplit_once('-').unwrap_or(("1", "1"));
        let (y, m): (u32, u32) = (y.parse().unwrap_or(1), m.parse().unwrap_or(1));
        let leap = y.is_multiple_of(4) && !y.is_multiple_of(100) || y.is_multiple_of(400);
        let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m as usize - 1];
        num(d, 2, 1, days)
    };
    let time = |s: &str| {
        let mut p = s.split(':');
        let (h, m, s, end) = (p.next(), p.next(), p.next(), p.next());
        let seconds = |s: &str| {
            let (whole, part) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b)));
            num(whole, 2, 0, 59) && part.is_none_or(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
        };
        h.is_some_and(|h| num(h, 2, 0, 23)) && m.is_some_and(|m| num(m, 2, 0, 59)) && s.is_none_or(seconds) && end.is_none()
    };
    match ty {
        "date" => date(v),
        "month" => month(v),
        "time" => time(v),
        "week" => v.split_once("-W").is_some_and(|(y, w)| num(y, y.len().max(4), 1, 275_760) && num(w, 2, 1, 53)),
        _ => v.split_once(['T', ' ']).is_some_and(|(d, t)| date(d) && time(t)),
    }
}

/// The name of the first file of an input, and in the next line what is shown.
pub(crate) fn chosen_files(e: &rustium_dom::Element) -> &str {
    e.state.value.as_deref().unwrap_or("")
}
/// The `value` of a form control as scripts see it.
pub(crate) fn control_value(core: &Core, n: NodeId) -> String {
    let Some(e) = core.doc.element(n) else { return String::new() };
    match e.name.as_str() {
        "input" => {
            let ty = forms::input_type(&core.doc, n);
            match value_mode(&ty) {
                Mode::Value => sanitize(e, &ty, &core.doc.control_value(n)),
                Mode::Default => e.attr("value").unwrap_or("").to_string(),
                Mode::On => e.attr("value").unwrap_or("on").to_string(),
                Mode::File => chosen_files(e).split_once('\n').map_or(String::new(), |(name, _)| format!("C:\\fakepath\\{name}")),
            }
        }
        "textarea" => core.doc.control_value(n).replace("\r\n", "\n").replace('\r', "\n"),
        "select" => {
            let options = core.doc.options(n);
            let i = selected_index(core, n);
            options.get(i as usize).map_or(String::new(), |&o| option_value(core, o))
        }
        "option" => option_value(core, n),
        "output" => core.doc.text_content(n),
        _ => e.attr("value").unwrap_or("").to_string(),
    }
}
/// Sets the value of a control the way a script does.
fn put_value(vm: &mut Vm, n: NodeId, v: String) -> Res<()> {
    let core_ = core(vm);
    let Some(e) = core_.doc.element(n) else { return Ok(()) };
    match e.name.as_str() {
        "select" => {
            let i = core_.doc.options(n).iter().position(|&o| option_value(core_, o) == v);
            select_index(core_, n, i.map_or(-1, |i| i as i32));
            crate::picker::show_selected(vm, n);
            return Ok(());
        }
        "input" => {
            let ty = forms::input_type(&core_.doc, n);
            match value_mode(&ty) {
                Mode::Value => {
                    let v = sanitize(e, &ty, &v);
                    change_value(core_, n, &v);
                }
                Mode::File if v.is_empty() => forms::set_value(&mut core_.doc, n, ""),
                Mode::File => {
                    return Err(failed(vm, "InvalidStateError", "This input element accepts a filename, which may only be programmatically set to the empty string."));
                }
                _ => core_.set_attribute(n, "value", &v),
            }
        }
        "textarea" => change_value(core_, n, &v.replace("\r\n", "\n").replace('\r', "\n")),
        _ => core_.set_attribute(n, "value", &v),
    }
    settle(vm);
    Ok(())
}
fn change_value(core: &mut Core, n: NodeId, v: &str) {
    core.set_flags(n, crate::validity::EDITED, 0);
    let old = core.doc.control_value(n);
    if old != v && old.replace("\r\n", "\n") != v {
        let end = node::units(v);
        if let Some(e) = core.doc.element_mut(n) {
            e.state.selection = (end, end, 0);
        }
        core.control_changed(n);
    }
    forms::set_value(&mut core.doc, n, v);
}

fn get_value(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let n = element(vm, this)?;
    let v = control_value(core(vm), n);
    string(vm, v)
}
fn set_value(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let n = element(vm, this)?;
    let v = if is(core(vm), n, "option") { text(vm, args, 0)? } else { text_or_empty(vm, args, 0)? };
    put_value(vm, n, v)?;
    Ok(Value::Undefined)
}

const FORM_OWNER: M = M::Get("form", |vm, this, _| {
    let n = element(vm, this)?;
    let f = shown_form(core(vm), n, n);
    Ok(wrap_opt(vm, f))
});
/// That of a legend is the one of its fieldset.
const LEGEND_FORM: M = M::Get("form", |vm, this, _| {
    let n = element(vm, this)?;
    let core_ = core(vm);
    let f = core_.doc.parent(n).filter(|&p| is(core_, p, "fieldset")).and_then(|p| shown_form(core_, p, n));
    Ok(wrap_opt(vm, f))
});
/// The form of a control as `from` may see it.
pub(crate) fn shown_form(core: &Core, n: NodeId, from: NodeId) -> Option<NodeId> {
    Some(super::event::retarget(core, forms::form_of(&core.doc, n)?, Some(from)))
}

/// Whether this is a custom element that takes part in forms.
pub(crate) fn is_face(e: &Element) -> bool {
    e.state.flags & rustium_dom::ASSOCIATED != 0
}
fn is_labelable(e: &Element) -> bool {
    match e.name.as_str() {
        "input" => !e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        "button" | "meter" | "output" | "progress" | "select" | "textarea" => e.ns == Namespace::Html,
        _ => is_face(e),
    }
}
/// Whether an element does something with a click itself (§3.2.5.2.7).
pub(crate) fn is_interactive(e: &Element) -> bool {
    e.ns == Namespace::Html
        && match e.name.as_str() {
            "a" => e.attr("href").is_some(),
            "audio" | "video" => e.attr("controls").is_some(),
            "img" => e.attr("usemap").is_some(),
            "input" => !e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
            "button" | "details" | "embed" | "iframe" | "label" | "select" | "textarea" => true,
            _ => false,
        }
}
/// The control that a label is for.
pub(crate) fn labeled_control(core: &Core, label: NodeId) -> Option<NodeId> {
    let ok = |n: NodeId| core.doc.element(n).is_some_and(is_labelable);
    match core.doc.attr(label, "for") {
        Some(id) => core.doc.by_id(core.doc.root(label), id).and_then(|n| core.doc.aim(n)).filter(|&n| ok(n)),
        None => core.doc.descendants(label).filter_map(|n| core.doc.aim(n)).find(|&n| ok(n)),
    }
}
const LABELS: M = M::Get("labels", |vm, this, _| {
    let n = element(vm, this)?;
    labels(vm, n)
});
/// The labels of a control.
pub(super) fn labels(vm: &mut Vm, n: NodeId) -> Res {
    if !core(vm).doc.element(n).is_some_and(is_labelable) {
        return Ok(Value::Null);
    }
    Ok(same(vm, n, 20, |vm| {
        new_collection(vm, c::NODE_LIST, Items::Listed(n, |core, n| {
            let doc = &core.doc;
            doc.around(n).into_iter().filter(|&l| is(core, l, "label") && labeled_control(core, l) == Some(n)).collect()
        }))
    }))
}

/// Whether a control has text that can be selected.
fn has_selection(core: &Core, n: NodeId) -> bool {
    is(core, n, "textarea")
        || selects(&forms::input_type(&core.doc, n))
}
fn selection(vm: &mut Vm, this: Value) -> Res<Option<(NodeId, (u32, u32, u8))>> {
    let n = html(vm, this, &["input", "textarea"])?;
    let core = core(vm);
    if !has_selection(core, n) {
        return Ok(None);
    }
    let end = node::units(&core.doc.control_value(n));
    let s = core.doc.element(n).map_or((0, 0, 0), |e| e.state.selection);
    Ok(Some((n, (s.0.min(end), s.1.min(end), s.2))))
}
fn put_selection(vm: &mut Vm, n: NodeId, start: u32, end: u32, direction: u8) {
    let core = core(vm);
    let len = node::units(&core.doc.control_value(n));
    let end = end.min(len);
    let new = (start.min(end), end, direction);
    let Some(e) = core.doc.element(n).filter(|e| e.state.selection != new) else { return };
    let _ = e;
    if let Some(e) = core.doc.element_mut(n) {
        e.state.selection = new;
    }
    core.field_selection_moved(n);
    let pending = |t: &Task| matches!(t, Task::Event { target: Some(t), kind: "select", .. } if *t == n);
    if !core.tasks.iter().any(pending) {
        core.tasks.push_back(Task::Event { target: Some(n), kind: "select", bubbles: true });
    }
}
fn no_selection(vm: &mut Vm, n: NodeId) -> Value {
    let ty = forms::input_type(&core(vm).doc, n);
    let m = format!("The input element's type ('{ty}') does not support selection.");
    failed(vm, "InvalidStateError", &m)
}
fn selection_part(vm: &mut Vm, this: Value, args: &[Value], which: u8) -> Res {
    let n = html(vm, this, &["input", "textarea"])?;
    let Some((_, (s, e, d))) = selection(vm, this)? else { return Err(no_selection(vm, n)) };
    match which {
        0 => {
            let v = vm.to_uint32(arg(args, 0))?;
            put_selection(vm, n, v, e.max(v), d);
        }
        1 => {
            let v = vm.to_uint32(arg(args, 0))?;
            put_selection(vm, n, s, v, d);
        }
        _ => {
            let d = direction(vm, arg(args, 0))?;
            put_selection(vm, n, s, e, d);
        }
    }
    Ok(Value::Undefined)
}
fn direction(vm: &mut Vm, v: Value) -> Res<u8> {
    if v.is_undefined() {
        return Ok(0);
    }
    Ok(match vm.to_text(v)?.as_str() {
        "forward" => 1,
        "backward" => 2,
        _ => 0,
    })
}
fn set_range_text(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let n = html(vm, this, &["input", "textarea"])?;
    let Some((_, (s, e, d))) = selection(vm, this)? else { return Err(no_selection(vm, n)) };
    let new = text(vm, args, 0)?;
    let (from, to) = if args.len() > 1 { (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?) } else { (s, e) };
    if from > to {
        return Err(failed(vm, "IndexSizeError", "The provided start value is larger than the provided end value."));
    }
    let mode = if arg(args, 3).is_undefined() { "preserve".into() } else { text(vm, args, 3)? };
    let old = core(vm).doc.control_value(n);
    let len = node::units(&old);
    let (from, to) = (from.min(len), to.min(len));
    let value = format!("{}{new}{}", node::substring(&old, 0, from), node::substring(&old, to, u32::MAX));
    forms::set_value(&mut core(vm).doc, n, &value);
    core(vm).control_changed(n);
    let new_end = from + node::units(&new);
    let moved = |p: u32, end: bool| {
        if p > to {
            p + new_end - to
        } else if p > from {
            if end { new_end } else { from }
        } else {
            p
        }
    };
    let (s, e) = match mode.as_str() {
        "select" => (from, new_end),
        "start" => (from, from),
        "end" => (new_end, new_end),
        _ => (moved(s, false), moved(e, true)),
    };
    put_selection(vm, n, s, e, d);
    Ok(Value::Undefined)
}

const SELECTION: &[M] = &[
    M::GetSet(
        "selectionStart",
        |vm, this, _| Ok(selection(vm, this)?.map_or(Value::Null, |s| Value::Num(s.1 .0 as f64))),
        |vm, this, args| selection_part(vm, this, args, 0),
    ),
    M::GetSet(
        "selectionEnd",
        |vm, this, _| Ok(selection(vm, this)?.map_or(Value::Null, |s| Value::Num(s.1 .1 as f64))),
        |vm, this, args| selection_part(vm, this, args, 1),
    ),
    M::GetSet(
        "selectionDirection",
        |vm, this, _| match selection(vm, this)? {
            Some(s) => string(vm, ["none", "forward", "backward"][s.1 .2 as usize]),
            None => Ok(Value::Null),
        },
        |vm, this, args| selection_part(vm, this, args, 2),
    ),
    M::Fn("setSelectionRange", 2, |vm, this, args| {
        let n = html(vm, this, &["input", "textarea"])?;
        if !has_selection(core(vm), n) {
            return Err(no_selection(vm, n));
        }
        let (s, e) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
        let d = direction(vm, arg(args, 2))?;
        put_selection(vm, n, s, e, d);
        Ok(Value::Undefined)
    }),
    M::Fn("setRangeText", 1, set_range_text),
    M::Fn("select", 0, |vm, this, _| {
        let n = html(vm, this, &["input", "textarea"])?;
        put_selection(vm, n, 0, u32::MAX, 0);
        Ok(Value::Undefined)
    }),
    M::GetSet("value", get_value, set_value),
    FORM_OWNER,
    LABELS,
];

const KNOWN_TYPES: &[&str] = &[
    "hidden", "text", "search", "tel", "url", "email", "password", "date", "month", "week", "time", "datetime-local",
    "number", "range", "color", "checkbox", "radio", "file", "submit", "image", "reset", "button",
];

macro_rules! state_flag {
    ($name:literal, $field:ident) => {
        M::GetSet(
            $name,
            |vm, this, _| {
                let n = element(vm, this)?;
                Ok(Value::Bool(core(vm).doc.element(n).is_some_and(|e| e.state.$field)))
            },
            |vm, this, args| {
                let n = element(vm, this)?;
                let on = vm.truthy(arg(args, 0));
                if let Some(e) = core(vm).doc.element_mut(n) {
                    e.state.$field = on;
                }
                core(vm).mark(crate::core::Dirty::Style);
                Ok(Value::Undefined)
            },
        )
    };
}

const METHODS: &[&str] = &["get", "post", "dialog"];
const REFERRERS: &[&str] = &["no-referrer", "no-referrer-when-downgrade", "same-origin", "origin", "strict-origin", "origin-when-cross-origin", "strict-origin-when-cross-origin", "unsafe-url"];
const ENCTYPES: &[&str] = &["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];
const CORS: Reflect = Reflect::Cors;

const INPUT: &[M] = &[
    M::Attr("accept", "accept", Text),
    M::Attr("alt", "alt", Text),
    M::Attr("autocomplete", "autocomplete", Text),
    M::Attr("defaultChecked", "checked", Flag),
    M::GetSet(
        "checked",
        |vm, this, _| {
            let n = html(vm, this, &["input"])?;
            Ok(Value::Bool(core(vm).doc.is_checked(n)))
        },
        |vm, this, args| {
            let n = html(vm, this, &["input"])?;
            let on = vm.truthy(arg(args, 0));
            set_checked(core(vm), n, on);
            Ok(Value::Undefined)
        },
    ),
    M::Attr("dirName", "dirname", Text),
    M::Attr("disabled", "disabled", Flag),
    M::Attr("formAction", "formaction", Url),
    M::Attr("formEnctype", "formenctype", Keyword(ENCTYPES, "", "application/x-www-form-urlencoded")),
    M::Attr("formMethod", "formmethod", Keyword(METHODS, "", "get")),
    M::Attr("formNoValidate", "formnovalidate", Flag),
    M::Attr("formTarget", "formtarget", Text),
    M::GetSet("height", |vm, this, _| { html(vm, this, &["input"])?; image_side(vm, this, true) }, |vm, this, args| set_count(vm, this, args, "height")),
    M::GetSet("width", |vm, this, _| { html(vm, this, &["input"])?; image_side(vm, this, false) }, |vm, this, args| set_count(vm, this, args, "width")),
    state_flag!("indeterminate", indeterminate),
    M::Get("list", |vm, this, _| {
        let n = html(vm, this, &["input"])?;
        let core_ = core(vm);
        let id = core_.doc.attr(n, "list").unwrap_or("").to_string();
        let l = core_.doc.by_id(core_.doc.root(n), &id).filter(|&l| core_.doc.aim(l).is_some_and(|l| is(core_, l, "datalist")));
        Ok(wrap_opt(vm, l))
    }),
    M::Attr("alpha", "alpha", Flag),
    M::Attr("colorSpace", "colorspace", Keyword(&["limited-srgb", "display-p3"], "limited-srgb", "limited-srgb")),
    M::Attr("max", "max", Text),
    M::Attr("maxLength", "maxlength", Count(-1)),
    M::Attr("min", "min", Text),
    M::Attr("minLength", "minlength", Count(-1)),
    M::Attr("multiple", "multiple", Flag),
    M::Attr("name", "name", Text),
    M::Attr("pattern", "pattern", Text),
    M::Attr("placeholder", "placeholder", Text),
    M::Attr("readOnly", "readonly", Flag),
    M::Attr("required", "required", Flag),
    M::Attr("size", "size", Count(20)),
    M::Attr("src", "src", Url),
    M::Attr("step", "step", Text),
    M::Attr("switch", "switch", Flag),
    M::Attr("type", "type", Keyword(KNOWN_TYPES, "text", "text")),
    M::Attr("defaultValue", "value", Text),
    M::Attr("useMap", "usemap", Text),
    M::Attr("align", "align", Text),
    M::Attr("webkitdirectory", "webkitdirectory", Flag),
    M::Attr("capture", "capture", Text),
    M::Get("webkitEntries", |vm, _, _| Ok(Value::Obj(vm.new_array(Vec::new())))),
];

const TEXTAREA: &[M] = &[
    M::Attr("autocomplete", "autocomplete", Text),
    M::Attr("cols", "cols", Count(20)),
    M::Attr("rows", "rows", Count(2)),
    M::Attr("dirName", "dirname", Text),
    M::Attr("disabled", "disabled", Flag),
    M::Attr("maxLength", "maxlength", Count(-1)),
    M::Attr("minLength", "minlength", Count(-1)),
    M::Attr("name", "name", Text),
    M::Attr("placeholder", "placeholder", Text),
    M::Attr("readOnly", "readonly", Flag),
    M::Attr("required", "required", Flag),
    M::Attr("wrap", "wrap", Text),
    M::Get("type", |vm, _, _| string(vm, "textarea")),
    M::Get("textLength", |vm, this, _| {
        let n = html(vm, this, &["textarea"])?;
        let v = control_value(core(vm), n);
        Ok(Value::Num(node::units(&v) as f64))
    }),
    M::GetSet(
        "defaultValue",
        |vm, this, _| {
            let n = html(vm, this, &["textarea"])?;
            let v = core(vm).doc.text_content(n);
            string(vm, v)
        },
        |vm, this, args| {
            let n = html(vm, this, &["textarea"])?;
            let v = text(vm, args, 0)?;
            node::set_text(core(vm), n, &v);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
];

const BUTTON: &[M] = &[
    M::Attr("disabled", "disabled", Flag),
    M::Attr("formAction", "formaction", Url),
    M::Attr("formEnctype", "formenctype", Keyword(ENCTYPES, "", "application/x-www-form-urlencoded")),
    M::Attr("formMethod", "formmethod", Keyword(METHODS, "", "get")),
    M::Attr("formNoValidate", "formnovalidate", Flag),
    M::Attr("formTarget", "formtarget", Text),
    M::Attr("name", "name", Text),
    M::GetSet(
        "type",
        |vm, this, _| {
            let n = html(vm, this, &["button"])?;
            let t = forms::button_type(&core(vm).doc, n);
            string(vm, t)
        },
        |vm, this, args| {
            let n = html(vm, this, &["button"])?;
            let v = text(vm, args, 0)?;
            core(vm).set_attribute(n, "type", &v);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::Attr("value", "value", Text),
    FORM_OWNER,
    LABELS,
];

const SELECT: &[M] = &[
    M::Attr("autocomplete", "autocomplete", Text),
    M::Attr("disabled", "disabled", Flag),
    M::Attr("multiple", "multiple", Flag),
    M::Attr("name", "name", Text),
    M::Attr("required", "required", Flag),
    M::Attr("size", "size", Count(0)),
    M::Get("type", |vm, this, _| {
        let n = html(vm, this, &["select"])?;
        let many = core(vm).doc.attr(n, "multiple").is_some();
        string(vm, if many { "select-multiple" } else { "select-one" })
    }),
    M::Get("options", |vm, this, _| {
        let n = html(vm, this, &["select"])?;
        Ok(same(vm, n, 21, |vm| new_collection(vm, c::HTML_OPTIONS, Items::Listed(n, |c, n| c.doc.options(n)))))
    }),
    M::Get("selectedOptions", |vm, this, _| {
        let n = html(vm, this, &["select"])?;
        Ok(same(vm, n, 25, |vm| new_collection(vm, c::HTML_COLLECTION, Items::Listed(n, |c, n| c.doc.chosen_options(n)))))
    }),
    M::GetSet(
        "length",
        |vm, this, _| {
            let n = html(vm, this, &["select"])?;
            Ok(Value::Num(core(vm).doc.options(n).len() as f64))
        },
        |vm, this, args| {
            let n = html(vm, this, &["select"])?;
            let len = vm.to_uint32(arg(args, 0))? as usize;
            set_option_count(vm, n, len);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "selectedIndex",
        |vm, this, _| {
            let n = html(vm, this, &["select"])?;
            Ok(Value::Num(selected_index(core(vm), n) as f64))
        },
        |vm, this, args| {
            let n = html(vm, this, &["select"])?;
            let i = vm.to_int32(arg(args, 0))?;
            select_index(core(vm), n, i);
            crate::picker::show_selected(vm, n);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet("value", get_value, set_value),
    M::Fn("item", 1, |vm, this, args| {
        let n = html(vm, this, &["select"])?;
        let i = vm.to_uint32(arg(args, 0))?;
        let o = core(vm).doc.options(n).get(i as usize).copied();
        Ok(wrap_opt(vm, o))
    }),
    M::Fn("namedItem", 1, |vm, this, args| {
        let n = html(vm, this, &["select"])?;
        let name = text(vm, args, 0)?;
        let doc = &core(vm).doc;
        let o = doc.options(n).into_iter().filter(|_| !name.is_empty()).find(|&o| doc.attr(o, "id") == Some(&name) || doc.attr(o, "name") == Some(&name));
        Ok(wrap_opt(vm, o))
    }),
    M::Fn("add", 1, |vm, this, args| {
        let n = html(vm, this, &["select"])?;
        add_option(vm, n, args)
    }),
    M::Fn("remove", 0, |vm, this, args| {
        let n = html(vm, this, &["select"])?;
        if args.is_empty() {
            core(vm).remove(n);
            settle(vm);
        } else {
            let i = vm.to_int32(args[0])?;
            remove_option(vm, n, i);
        }
        Ok(Value::Undefined)
    }),
    FORM_OWNER,
    LABELS,
];

const OPTION: &[M] = &[
    M::Attr("disabled", "disabled", Flag),
    M::Attr("defaultSelected", "selected", Flag),
    M::GetSet(
        "label",
        |vm, this, _| {
            let n = html(vm, this, &["option"])?;
            let core = core(vm);
            let s = core.doc.attr(n, "label").map_or_else(|| option_text(core, n), str::to_string);
            string(vm, s)
        },
        |vm, this, args| {
            let n = html(vm, this, &["option"])?;
            let v = text(vm, args, 0)?;
            core(vm).set_attribute(n, "label", &v);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "selected",
        |vm, this, _| {
            let n = html(vm, this, &["option"])?;
            let core = core(vm);
            let on = match select_of(core, n) {
                Some(s) if !core.doc.is_list_box(s) => core.doc.selected_option(s) == Some(n),
                _ => core.doc.is_checked(n),
            };
            Ok(Value::Bool(on))
        },
        |vm, this, args| {
            let n = html(vm, this, &["option"])?;
            let on = vm.truthy(arg(args, 0));
            let core = core(vm);
            let select = select_of(core, n);
            put_selected(core, n, on);
            if let Some(s) = select {
                if on {
                    forms::single_option(&mut core.doc, s, Some(n));
                } else {
                    forms::unblank(&mut core.doc, s);
                }
            }
            core.mark(crate::core::Dirty::Style);
            if let Some(s) = select {
                crate::picker::show_selected(vm, s);
            }
            Ok(Value::Undefined)
        },
    ),
    M::GetSet("value", get_value, set_value),
    M::GetSet(
        "text",
        |vm, this, _| {
            let n = html(vm, this, &["option"])?;
            let s = option_text(core(vm), n);
            string(vm, s)
        },
        set_text_member,
    ),
    M::Get("index", |vm, this, _| {
        let n = html(vm, this, &["option"])?;
        let core = core(vm);
        let i = select_of(core, n).and_then(|s| core.doc.options(s).iter().position(|&o| o == n));
        Ok(Value::Num(i.unwrap_or(0) as f64))
    }),
    M::Get("form", |vm, this, _| {
        let n = html(vm, this, &["option"])?;
        let core_ = core(vm);
        let f = select_of(core_, n).and_then(|s| forms::form_of(&core_.doc, s));
        Ok(wrap_opt(vm, f))
    }),
];

/// What an `<output>` shows after a reset.
pub(crate) fn output_default(core: &Core, n: NodeId) -> String {
    let set = core.doc.element(n).and_then(|e| e.state.value.clone());
    set.unwrap_or_else(|| core.doc.text_content(n))
}

/// `text` of scripts, options, titles and links.
fn get_text_member(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let n = element(vm, this)?;
    let doc = &core(vm).doc;
    let s = if doc.is_html(n, "script") || doc.is_html(n, "title") {
        // What elements in it say does not count.
        doc.children(n).iter().filter_map(|&c| if let NodeData::Text(t) = &doc.node(c).data { Some(&**t) } else { None }).collect()
    } else {
        doc.text_content(n)
    };
    string(vm, s)
}
/// The text for an element, which must be a trusted one for scripts.
pub(crate) fn script_text(vm: &mut Vm, n: NodeId, v: Value, sink: &str) -> Res<String> {
    if crate::policy::trusted_state(&core(vm).rules.csp) == 0 || !core(vm).doc.element(n).is_some_and(|e| e.name == "script") {
        return vm.to_text(v);
    }
    let sink = if core(vm).doc.is_html(n, "script") { sink.to_string() } else { sink.replace("HTML", "SVG") };
    let s = super::trusted(vm, v, "TrustedScript", &sink)?;
    core(vm).trusted_text.insert(n, s.clone());
    Ok(s)
}
fn set_inner_text(vm: &mut Vm, n: NodeId, s: &str) {
    let core = core(vm);
    let f = text_fragment(core, s);
    core.remove_children(n);
    core.insert(n, f, None);
    settle(vm);
}
/// What a script gets from the page's scripts.
fn from_script(vm: &mut Vm, this: Value, args: &[Value], sink: &str) -> Res<(NodeId, String)> {
    let n = html(vm, this, &["script"])?;
    let v = if arg(args, 0).is_nullish() && sink.ends_with('t') { vm.new_str(if matches!(arg(args, 0), Value::Null) || sink.ends_with("Content") { "" } else { "undefined" }) } else { arg(args, 0) };
    Ok((n, script_text(vm, n, v, sink)?))
}
fn set_text_member(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let n = element(vm, this)?;
    let s = script_text(vm, n, arg(args, 0), "HTMLScriptElement text")?;
    node::set_text(core(vm), n, &s);
    settle(vm);
    Ok(Value::Undefined)
}

const FORM: &[M] = &[
    REL_LIST,
    M::Attr("acceptCharset", "accept-charset", Text),
    M::Attr("action", "action", Url),
    M::Attr("autocomplete", "autocomplete", Keyword(&["on", "off"], "on", "on")),
    M::Attr("enctype", "enctype", Keyword(ENCTYPES, "application/x-www-form-urlencoded", "application/x-www-form-urlencoded")),
    M::Attr("encoding", "enctype", Keyword(ENCTYPES, "application/x-www-form-urlencoded", "application/x-www-form-urlencoded")),
    M::Attr("method", "method", Keyword(METHODS, "get", "get")),
    M::Attr("name", "name", Text),
    M::Attr("noValidate", "novalidate", Flag),
    M::Attr("target", "target", Text),
    M::Attr("rel", "rel", Text),
    M::Get("elements", |vm, this, _| {
        let n = html(vm, this, &["form"])?;
        Ok(same(vm, n, 22, |vm| new_collection(vm, c::HTML_FORM_CONTROLS, Items::Listed(n, form_elements))))
    }),
    M::Get("length", |vm, this, _| {
        let n = html(vm, this, &["form"])?;
        Ok(Value::Num(form_elements(core(vm), n).len() as f64))
    }),
    M::Fn("submit", 0, |vm, this, _| {
        let n = html(vm, this, &["form"])?;
        interact::send_form(vm, n, None);
        Ok(Value::Undefined)
    }),
    M::Fn("requestSubmit", 0, |vm, this, args| {
        let n = html(vm, this, &["form"])?;
        let by = optional_node(vm, args, 0)?;
        if let Some(b) = by {
            let doc = &core(vm).doc;
            if !interact::submits(doc, b) {
                return Err(vm.type_error("Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button."));
            }
            if forms::form_of(doc, b) != Some(n) {
                let why = "Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not owned by this form element.";
                return Err(dom_error(vm, "NotFoundError", why));
            }
        }
        interact::submit_form(vm, n, by);
        Ok(Value::Undefined)
    }),
    M::Fn("reset", 0, |vm, this, _| {
        let n = html(vm, this, &["form"])?;
        interact::reset_form(vm, n);
        Ok(Value::Undefined)
    }),
];

// ---- links -------------------------------------------------------------

fn link_url(core: &Core, n: NodeId) -> Option<rustium_url::Url> {
    core.resolve(core.doc.attr(n, "href")?).ok()
}
macro_rules! url_part {
    ($name:literal, $part:expr) => {
        M::GetSet(
            $name,
            |vm, this, _| {
                let n = element(vm, this)?;
                let s = link_url(core(vm), n).map(|u| u.part($part));
                string(vm, s.unwrap_or_else(|| if $part == Part::Protocol { ":".into() } else { String::new() }))
            },
            |vm, this, args| {
                let n = element(vm, this)?;
                let v = text(vm, args, 0)?;
                if let Some(mut u) = link_url(core(vm), n) {
                    u.set_part($part, &v);
                    core(vm).set_attribute(n, "href", &u.to_string());
                    settle(vm);
                }
                Ok(Value::Undefined)
            },
        )
    };
}
const HYPERLINK: &[M] = &[
    M::Attr("href", "href", Url),
    M::Fn("toString", 0, |vm, this, _| {
        let n = element(vm, this)?;
        let core = core(vm);
        let s = link_url(core, n).map(|u| u.to_string()).unwrap_or_else(|| core.doc.attr(n, "href").unwrap_or("").to_string());
        string(vm, s)
    }),
    M::Get("origin", |vm, this, _| {
        let n = element(vm, this)?;
        let s = link_url(core(vm), n).map(|u| u.origin()).unwrap_or_default();
        string(vm, s)
    }),
    url_part!("protocol", Part::Protocol),
    url_part!("username", Part::Username),
    url_part!("password", Part::Password),
    url_part!("host", Part::Host),
    url_part!("hostname", Part::Hostname),
    url_part!("port", Part::Port),
    url_part!("pathname", Part::Pathname),
    url_part!("search", Part::Search),
    url_part!("hash", Part::Hash),
    M::Attr("target", "target", Text),
    M::Attr("download", "download", Text),
    M::Attr("ping", "ping", Text),
    M::Attr("rel", "rel", Text),
    M::Attr("referrerPolicy", "referrerpolicy", Keyword(REFERRERS, "", "")),
    REL_LIST,
];
/// Setting a list of tokens sets its attribute.
fn put_tokens(vm: &mut Vm, this: Value, args: &[Value], name: &str) -> Res {
    let n = element(vm, this)?;
    let v = text(vm, args, 0)?;
    core(vm).set_attribute(n, name, &v);
    settle(vm);
    Ok(Value::Undefined)
}
const REL_LIST: M = M::GetSet(
    "relList",
    |vm, this, _| {
        let n = element(vm, this)?;
        Ok(token_list(vm, n, "rel", 23))
    },
    |vm, this, args| put_tokens(vm, this, args, "rel"),
);

// ---- images ------------------------------------------------------------

/// The key of the image that an element shows.
fn shown(core: &Core, n: NodeId) -> Option<&str> {
    let e = core.doc.element(n)?;
    if e.is_html("input") {
        return e.attr("src").filter(|_| is_image_button(e));
    }
    e.current_src.as_deref()
}
fn is_image_button(e: &rustium_dom::Element) -> bool {
    e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image"))
}
fn image_size(core: &Core, n: NodeId) -> (f32, f32) {
    let waits = core.doc.element(n).is_some_and(|e| e.state.deferred && e.wanted.as_ref().is_none_or(|w| w.next.is_none()));
    shown(core, n).filter(|_| !waits).and_then(|u| core.res.images.get(u)).map_or((0.0, 0.0), |b| b.size)
}
/// The size an image is shown with, or its own.
fn image_side(vm: &mut Vm, this: Value, height: bool) -> Res {
    let n = element(vm, this)?;
    if core_ref(vm).doc.element(n).is_some_and(|e| e.is_html("input") && !is_image_button(e)) {
        return Ok(Value::Num(0.0));
    }
    super::frames::refit(vm);
    let core = core(vm);
    core.update();
    let shown = core.styles.get(n).filter(|_| core.in_page(n)).and_then(|s| {
        let r = core.element_rect(n)?;
        Some(if height { r.h() - s.border(0) - s.border(2) } else { r.w() - s.border(1) - s.border(3) })
    });
    let own = image_size(core, n);
    let said = core.doc.attr(n, if height { "height" } else { "width" }).and_then(|v| {
        let v = v.trim_start_matches([' ', '\t', '\n', '\u{c}', '\r']);
        let (v, minus) = v.strip_prefix('-').map_or((v.strip_prefix('+').unwrap_or(v), false), |v| (v, true));
        let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
        v[..end].parse::<i32>().ok().filter(|v| !minus || *v == 0)
    });
    let v = shown.map(f64::from).or(said.map(f64::from)).unwrap_or(if height { own.1 } else { own.0 } as f64);
    let whole = if core.doc.is_html(n, "input") { v.floor() } else { v.round() };
    Ok(Value::Num(whole))
}
fn set_count(vm: &mut Vm, this: Value, args: &[Value], name: &str) -> Res {
    let n = element(vm, this)?;
    let v = vm.to_uint32(arg(args, 0))?;
    core(vm).set_attribute(n, name, &(if v > i32::MAX as u32 { 0 } else { v }).to_string());
    settle(vm);
    Ok(Value::Undefined)
}
const LOADING: Reflect = Keyword(&["lazy", "eager"], "eager", "eager");
/// What a call of `decode()` goes by: a number for the image, and whether that
/// is missing (0), loading (1) or there (2).
pub(super) fn image_state(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let here = super::node::doc_of(core(vm), n) == page(vm) && super::frames::is_shown(vm);
    let core = core(vm);
    let Some(w) = core.wanted(n) else { return Ok(Value::Null) };
    if let Some(Value::Bool(v)) = args.get(1) {
        w.heard = *v;
    }
    let (turn, since, due) = (w.turn, w.since, w.due);
    let Some(e) = core.doc.element(n) else { return Ok(Value::Null) };
    let key = e.wanted.as_ref().and_then(|w| w.next.as_deref()).or(e.current_src.as_deref()).unwrap_or("");
    let state = match core.images.get(key).map(|i| i.loaded) {
        _ if !here => 0.0,
        _ if due => 1.0,
        Some(Some(true)) => 2.0,
        Some(None) => 1.0,
        None if e.state.deferred && !key.is_empty() => 1.0,
        _ => 0.0,
    };
    Ok(Value::Obj(vm.new_array(vec![Value::Num(turn as f64), Value::Num(state), Value::Num(since as f64)])))
}
const IMAGE: &[M] = &[
    M::Attr("alt", "alt", Text),
    M::Attr("src", "src", Url),
    M::Attr("srcset", "srcset", Text),
    M::Attr("sizes", "sizes", Text),
    M::Attr("crossOrigin", "crossorigin", CORS),
    M::Attr("useMap", "usemap", Text),
    M::Attr("isMap", "ismap", Flag),
    M::Attr("referrerPolicy", "referrerpolicy", Keyword(REFERRERS, "", "")),
    M::Attr("decoding", "decoding", Keyword(&["async", "sync", "auto"], "auto", "auto")),
    M::Attr("loading", "loading", LOADING),
    M::Attr("fetchPriority", "fetchpriority", Keyword(&["high", "low", "auto"], "auto", "auto")),
    M::Attr("name", "name", Text),
    M::Attr("align", "align", Text),
    M::Attr("border", "border", Text),
    M::Attr("hspace", "hspace", Count(0)),
    M::Attr("vspace", "vspace", Count(0)),
    M::Attr("longDesc", "longdesc", Url),
    M::Attr("lowsrc", "lowsrc", Url),
    M::GetSet("width", |vm, this, _| image_side(vm, this, false), |vm, this, args| set_count(vm, this, args, "width")),
    M::GetSet("height", |vm, this, _| image_side(vm, this, true), |vm, this, args| set_count(vm, this, args, "height")),
    M::Get("naturalWidth", |vm, this, _| {
        let n = element(vm, this)?;
        Ok(Value::Num(image_size(core(vm), n).0.round() as f64))
    }),
    M::Get("naturalHeight", |vm, this, _| {
        let n = element(vm, this)?;
        Ok(Value::Num(image_size(core(vm), n).1.round() as f64))
    }),
    M::Get("complete", |vm, this, _| {
        let n = element(vm, this)?;
        let core = core(vm);
        let Some(e) = core.doc.element(n) else { return Ok(Value::Null) };
        let nothing = e.attr("srcset").is_none() && e.attr("src").is_none_or(|s| s.is_empty());
        let waits = e.state.deferred || e.wanted.as_ref().is_some_and(|w| w.due || w.next.is_some());
        let done = || match shown(core, n) {
            None => false,
            Some("") => true,
            Some(u) => core.images.get(u).is_some_and(|i| i.loaded.is_some()),
        };
        Ok(Value::Bool(nothing || !waits && done()))
    }),
    M::Get("currentSrc", |vm, this, _| {
        let n = element(vm, this)?;
        let s = shown(core(vm), n).map_or(String::new(), |u| crate::pictures::address(u).to_string());
        string(vm, s)
    }),
    M::Get("x", |vm, this, _| {
        let n = element(vm, this)?;
        super::frames::refit(vm);
        core(vm).update();
        Ok(Value::Num(core(vm).element_rect(n).map_or(0.0, |r| r.x0).round() as f64))
    }),
    M::Get("y", |vm, this, _| {
        let n = element(vm, this)?;
        super::frames::refit(vm);
        core(vm).update();
        Ok(Value::Num(core(vm).element_rect(n).map_or(0.0, |r| r.y0).round() as f64))
    }),
];

// ---- scripts -----------------------------------------------------------

const SCRIPT: &[M] = &[
    M::Attr("src", "src", Url),
    M::Attr("type", "type", Text),
    M::Attr("noModule", "nomodule", Flag),
    M::Attr("defer", "defer", Flag),
    M::Attr("crossOrigin", "crossorigin", CORS),
    M::Attr("integrity", "integrity", Text),
    M::Attr("referrerPolicy", "referrerpolicy", Keyword(REFERRERS, "", "")),
    M::Attr("fetchPriority", "fetchpriority", Keyword(&["high", "low", "auto"], "auto", "auto")),
    M::Attr("charset", "charset", Text),
    M::Attr("event", "event", Text),
    M::Attr("htmlFor", "for", Text),
    M::GetSet(
        "async",
        |vm, this, _| {
            let n = html(vm, this, &["script"])?;
            let core = core(vm);
            Ok(Value::Bool(core.doc.attr(n, "async").is_some() || core.js.scripts.forces_async(n)))
        },
        |vm, this, args| {
            let n = html(vm, this, &["script"])?;
            let on = vm.truthy(arg(args, 0));
            js(vm).scripts.not_async.insert(n);
            if on {
                core(vm).set_attribute(n, "async", "");
            } else {
                core(vm).remove_attribute(n, Namespace::Null, "async");
            }
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet("innerText", get_inner_text, |vm, this, args| {
        let (n, s) = from_script(vm, this, args, "HTMLScriptElement innerText")?;
        set_inner_text(vm, n, &s);
        Ok(Value::Undefined)
    }),
    M::GetSet("textContent", node::get_text_content, |vm, this, args| {
        let (n, s) = from_script(vm, this, args, "HTMLScriptElement textContent")?;
        node::set_text(core(vm), n, &s);
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::GetSet("text", get_text_member, set_text_member),
    M::Static("supports", 1, |vm, _, args| {
        let s = text(vm, args, 0)?;
        Ok(Value::Bool(matches!(s.as_str(), "classic" | "module" | "importmap")))
    }),
];

// ---- marquees ----------------------------------------------------------

/// `start` and `stop`. The content of a marquee does not move here yet, so there is nothing to change.
fn roll(vm: &mut Vm, this: Value) -> Res {
    node_arg(vm, &[this], 0)?;
    Ok(Value::Undefined)
}

// ---- text --------------------------------------------------------------

/// The text of an element as it is shown (§3.2.7).
/// A part of a document, from one place to another.
pub(crate) struct Cut(pub (NodeId, u32), pub (NodeId, u32));
impl Cut {
    /// What of a text is in it.
    fn of_text(&self, doc: &Document, n: NodeId, t: &str) -> Option<(u32, u32)> {
        let len = t.encode_utf16().count() as u32;
        let from = if n == self.0 .0 { self.0 .1 } else { 0 };
        let to = if n == self.1 .0 { self.1 .1 } else { len };
        let near = |a, b| super::range::compare(doc, a, b).is_some_and(|o| o != std::cmp::Ordering::Greater);
        (from < to && near(self.0, (n, from)) && near((n, to), self.1)).then_some((from, to))
    }
    /// Whether all of a node is in it.
    fn has(&self, doc: &Document, n: NodeId) -> bool {
        let near = |a, b| super::range::compare(doc, a, b).is_some_and(|o| o != std::cmp::Ordering::Greater);
        let i = doc.index(n) as u32;
        doc.parent(n).is_some_and(|p| near(self.0, (p, i)) && near((p, i + 1), self.1))
    }
    fn ends_inside(&self, doc: &Document) -> bool {
        matches!(&doc.node(self.1 .0).data, NodeData::Text(t) if (self.1 .1 as usize) < t.encode_utf16().count())
    }
}
fn from_units(t: &str, from: u32, to: u32) -> String {
    let units: Vec<u16> = t.encode_utf16().skip(from as usize).take((to - from) as usize).collect();
    String::from_utf16_lossy(&units)
}
fn inner_text(core: &mut Core, n: NodeId) -> String {
    if !core.in_page(n) {
        return core.doc.text_content(n);
    }
    // Styles tell nearly everything; where boxes are matters only to those
    // that are left out while they are far away.
    core.settle_styles();
    if core.has_unjudged(n) {
        core.update();
    }
    if core.styles.get(n).is_none_or(|s| s.display == Display::None) {
        return core.doc.text_content(n);
    }
    shown_text(core, n, None)
}
/// The text below a node as it can be seen, or the part of it in a range.
pub(crate) fn shown_text(core: &Core, n: NodeId, cut: Option<&Cut>) -> String {
    enum Item {
        Text(String),
        /// Text whose spaces stay.
        Kept(String),
        /// Something else in a line.
        Other,
        /// Where a box within a line begins.
        Start,
        /// Line breaks that collapse with others around them.
        Lines(u8),
    }
    fn walk(core: &Core, n: NodeId, out: &mut Vec<Item>, cut: Option<&Cut>) {
        if core.skips(n) {
            return;
        }
        if cut.is_none() && (["textarea", "img", "input", "canvas"].iter().any(|k| core.doc.is_html(n, k)) || core.doc.element(n).is_some_and(rustium_dom::is_asker)) {
            return;
        }
        // Each option has a line.
        if cut.is_none() && core.doc.is_html(n, "select") {
            let options = core.doc.options(n);
            if options.is_empty() && !core.doc.children(n).is_empty() {
                out.push(Item::Lines(1));
            }
            for o in options {
                out.push(Item::Lines(1));
                out.push(Item::Text(core.doc.option_text(o)));
                out.push(Item::Lines(1));
            }
            return;
        }
        // These show something else than what is in them.
        if ["video", "audio", "iframe", "object", "select"].iter().any(|k| core.doc.is_html(n, k)) && cut.is_none() && core.doc.children(n).iter().all(|&c| core.doc.element(c).is_none()) {
            return;
        }
        // What a shadow tree shows is not the text of its host.
        let light = cut.is_none() && core.doc.element(n).is_some_and(|e| e.shadow.is_some());
        let children: Vec<NodeId> = if light { core.doc.children(n).to_vec() } else { core.doc.flat_children(n).to_vec() };
        for k in children {
            if light && core.doc.flat_parent(k).is_none() {
                continue;
            }
            if core.doc.is_html(n, "details") && core.doc.attr(n, "open").is_none() && !is_summary(core, k) {
                continue;
            }
            let Some(e) = core.doc.element(k) else {
                let NodeData::Text(t) = &core.doc.node(k).data else { continue };
                let Some(s) = core.styles.get(n).filter(|s| s.text.visible) else { continue };
                // Between the parts of a table there is no place for it, and in
                // drawings only within some text.
                let of_table = matches!(s.display, Display::Table | Display::InlineTable | Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup);
                let of_drawing = core.doc.element(n).is_some_and(|e| e.ns == Namespace::Svg && !matches!(e.name.as_str(), "text" | "tspan" | "textPath" | "a"));
                if of_table && t.trim_ascii().is_empty() || of_drawing {
                    continue;
                }
                let keep = s.text.white_space;
                let (mut t, mut middle) = (std::borrow::Cow::Borrowed(t.as_str()), false);
                if let Some(cut) = cut {
                    if s.text.no_select || s.is_inert() {
                        continue;
                    }
                    let Some((from, to)) = cut.of_text(&core.doc, k, &t) else { continue };
                    (t, middle) = (from_units(&t, from, to).into(), from > 0);
                }
                let t = &*t;
                let before = match out.last() {
                    Some(Item::Text(t) | Item::Kept(t)) => t.as_str(),
                    _ => "",
                };
                let t = rustium_layout::letters::transform(t, before, &s.text);
                if keep.keeps_spaces() {
                    out.push(Item::Kept(t.clone()));
                    continue;
                }
                // Spaces collapse, also with those before.
                let mut after_space = match out.last() {
                    Some(Item::Text(t)) => t.ends_with([' ', '\n', '\t']) || t.is_empty(),
                    Some(Item::Kept(t)) => t.ends_with('\n'),
                    Some(Item::Other) => false,
                    _ => !middle,
                };
                let mut s = String::new();
                for c in t.chars() {
                    if c == '\n' && keep.keeps_lines() {
                        // A space before the end of a line is not seen.
                        if s.is_empty() {
                            trim_end(out);
                        } else if s.ends_with(' ') {
                            s.pop();
                        }
                        s.push('\n');
                        after_space = true;
                    } else if matches!(c, ' ' | '\n' | '\t' | '\r') {
                        if !std::mem::replace(&mut after_space, true) {
                            s.push(' ');
                        }
                    } else {
                        s.push(c);
                        after_space = false;
                    }
                }
                if !s.is_empty() {
                    out.push(Item::Text(s));
                }
                continue;
            };
            if let Some(cut) = cut.filter(|_| e.is_html("br")) {
                let hidden = core.styles.get(k).is_none_or(|s| matches!(s.display, Display::None | Display::Contents) || s.text.no_select || s.is_inert());
                if hidden || !cut.has(&core.doc, k) {
                    continue;
                }
            }
            if e.is_html("br") {
                trim_end(out);
                out.push(Item::Text("\n".into()));
                continue;
            }
            let Some(s) = core.styles.get(k).filter(|s| s.display != Display::None) else { continue };
            if matches!(e.name.as_str(), "input" | "textarea" | "video" | "audio" | "canvas" | "iframe" | "img" | "object") {
                if s.display.is_inline_level() && !s.is_out_of_flow() {
                    out.push(Item::Other);
                } else if !s.is_out_of_flow() {
                    trim_end(out);
                    out.push(Item::Lines(1));
                }
                continue;
            }
            let lines = match s.display {
                _ if e.is_html("p") && s.text.visible => 2,
                Display::TableCell | Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup | Display::Contents => 0,
                d if d.is_inline_level() => 0,
                _ => 1,
            };
            if lines > 0 {
                trim_end(out);
                out.push(Item::Lines(lines));
            }
            // Boxes in lines have lines of their own.
            let apart = d_is_apart(s.display);
            if apart {
                out.push(Item::Start);
            }
            walk(core, k, out, cut);
            if apart {
                trim_end(out);
                out.push(Item::Other);
            }
            let sibling = |d: Display| {
                std::iter::successors(core.doc.next_sibling(k), |&n| core.doc.next_sibling(n))
                    .any(|n| core.styles.get(n).is_some_and(|s| s.display == d))
            };
            if s.display == Display::TableCell && sibling(Display::TableCell) {
                trim_end(out);
                out.push(Item::Text("\t".into()));
            }
            if s.display == Display::TableRow {
                trim_end(out);
                if has_row_after(core, k) {
                    out.push(Item::Text("\n".into()));
                }
            }
            if lines > 0 {
                trim_end(out);
                out.push(Item::Lines(lines));
            }
        }
    }
    /// Whether a row is not the last one of its table.
    fn has_row_after(core: &Core, row: NodeId) -> bool {
        let is = |n: NodeId, d: Display| core.styles.get(n).is_some_and(|s| s.display == d);
        let mut n = row;
        loop {
            for k in std::iter::successors(core.doc.next_sibling(n), |&n| core.doc.next_sibling(n)) {
                if is(k, Display::TableRow) || core.doc.descendants(k).any(|r| is(r, Display::TableRow)) && !is(k, Display::Table) {
                    return true;
                }
            }
            match core.doc.parent(n) {
                Some(p) if core.styles.get(p).is_some_and(|s| !matches!(s.display, Display::Table | Display::InlineTable | Display::Block)) => n = p,
                _ => return false,
            }
        }
    }
    fn d_is_apart(d: Display) -> bool {
        matches!(d, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid)
    }
    /// Drops a collapsible space at the end of a line.
    fn trim_end(out: &mut [Item]) {
        if let Some(Item::Text(t)) = out.last_mut() {
            if t.ends_with(' ') {
                t.pop();
            }
        }
    }
    let mut items = Vec::new();
    walk(core, n, &mut items, cut);
    // Who selects a space at the end wants it.
    if cut.is_none_or(|c| !c.ends_inside(&core.doc)) {
        trim_end(&mut items);
    }
    let mut out = String::new();
    let mut lines = 0;
    for i in items {
        match i {
            Item::Lines(k) => lines = lines.max(k),
            Item::Other | Item::Start => {}
            Item::Text(t) | Item::Kept(t) if t.is_empty() => {}
            Item::Text(t) | Item::Kept(t) => {
                if !out.is_empty() {
                    out.extend(std::iter::repeat_n('\n', lines as usize));
                }
                lines = 0;
                out.push_str(&t);
            }
        }
    }
    out
}

/// Text with its line breaks as `<br>`, in a fragment.
fn text_fragment(core: &mut Core, s: &str) -> NodeId {
    let f = core.doc.create(NodeData::Fragment);
    for (i, line) in s.replace("\r\n", "\n").split(['\n', '\r']).enumerate() {
        if i > 0 {
            let br = core.doc.create_element(Namespace::Html, "br", Vec::new());
            core.doc.append(f, br);
        }
        if !line.is_empty() {
            let t = core.doc.create(NodeData::Text(line.to_string()));
            core.doc.append(f, t);
        }
    }
    f
}

fn get_inner_text(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let n = element(vm, this)?;
    let s = inner_text(core(vm), n);
    string(vm, s)
}

// ---- all elements ------------------------------------------------------

/// Whether an element takes part in the order of the Tab key by itself.
/// Whether an element is what a `<details>` shows when it is closed.
fn is_summary(core: &Core, n: NodeId) -> bool {
    let doc = &core.doc;
    doc.parent(n).is_some_and(|p| doc.is_html(p, "details") && doc.children(p).iter().find(|&&c| doc.is_html(c, "summary")) == Some(&n))
}

/// Whether an element is inert, by an attribute or a modal dialog.
pub(crate) fn is_blocked(core: &Core, n: NodeId) -> bool {
    let doc = &core.doc;
    let modal = doc.blocker(n);
    for a in std::iter::successors(Some(n), |&n| doc.flat_parent(n)) {
        let Some(e) = doc.element(a) else { continue };
        if e.attr("inert").is_some() && e.ns == Namespace::Html {
            return true;
        }
        if e.state.layer >= 2 {
            return Some(a) != modal;
        }
    }
    modal.is_some()
}

/// Whether an SVG element or something around it never shows where it is.
pub(crate) fn is_never_drawn(doc: &Document, n: NodeId) -> bool {
    std::iter::successors(Some(n), |&k| doc.flat_parent(k)).filter_map(|k| doc.element(k)).any(|e| {
        let hides = ["defs", "title", "desc", "metadata", "script", "style", "symbol", "marker", "pattern", "clipPath", "mask", "linearGradient", "radialGradient", "filter"];
        e.ns == Namespace::Svg && (hides.contains(&&*e.name) || e.name.starts_with("fe") && e.name[2..].starts_with(|c: char| c.is_ascii_uppercase()))
    })
}

pub(crate) fn is_focusable(core: &Core, n: NodeId) -> bool {
    let Some(e) = core.doc.element(n) else { return false };
    if is_blocked(core, n) || core.is_locked_away(n) {
        return false;
    }
    if is_face(e) && rustium_css::selector::is_disabled(&core.doc, n) {
        return false;
    }
    if e.ns == Namespace::Svg && is_never_drawn(&core.doc, n) {
        return false;
    }
    if e.attr("tabindex").and_then(parse_int).is_some() {
        return true;
    }
    if e.ns != Namespace::Html {
        return e.name == "a" && e.attr("href").is_some();
    }
    match e.name.as_str() {
        "a" | "area" => e.attr("href").is_some(),
        "input" => forms::input_type(&core.doc, n) != "hidden" && !rustium_css::selector::is_disabled(&core.doc, n),
        // The focus goes to the options of these, or to the whole drop-down.
        "select" if core.is_base_list(n) => false,
        "button" if core.doc.parent(n).is_some_and(|s| core.doc.is_html(s, "select") && core.doc.picker_button(s) == Some(n)) => false,
        "button" | "select" | "textarea" => !rustium_css::selector::is_disabled(&core.doc, n),
        "iframe" => true,
        _ if rustium_dom::is_asker(e) => true,
        "audio" | "video" => e.attr("controls").is_some(),
        "object" | "embed" => e.state.framed,
        "summary" => is_summary(core, n),
        "option" => {
            let select = core.doc.parent(n).and_then(|p| core.doc.select_around(p));
            let bits = rustium_dom::BASE_SELECT | rustium_dom::BASE_PICKER | rustium_dom::PICKING;
            select.is_some_and(|s| core.doc.looks(s, bits) || core.is_base_list(s)) && !rustium_css::selector::is_disabled(&core.doc, n)
        }
        _ => crate::interact::is_editing_host(core, n),
    }
}

/// Members that HTML, SVG and MathML elements share.
const ANY: &[M] = &[
    M::Get("dataset", |vm, this, _| {
        let n = element(vm, this)?;
        Ok(dataset(vm, n))
    }),
    M::GetSet(
        "style",
        |vm, this, _| {
            let n = element(vm, this)?;
            Ok(css::inline_style(vm, n))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let s = text(vm, args, 0)?;
            core(vm).by_cssom = true;
            core(vm).set_attribute(n, "style", &s);
            core(vm).by_cssom = false;
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "tabIndex",
        |vm, this, _| {
            let n = element(vm, this)?;
            let core = core(vm);
            let own = core.doc.attr(n, "tabindex").and_then(parse_int);
            let usual = || match core.doc.element(n).map_or("", |e| e.name.as_str()) {
                "a" | "area" | "button" | "frame" | "iframe" | "input" | "object" | "select" | "textarea" => 0,
                "summary" if is_summary(core, n) => 0,
                _ => -1,
            };
            Ok(Value::Num(own.unwrap_or_else(usual) as f64))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let i = vm.to_int32(arg(args, 0))?;
            core(vm).set_attribute(n, "tabindex", &i.to_string());
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "nonce",
        |vm, this, _| {
            let n = element(vm, this)?;
            let e = core(vm).doc.element(n);
            let v = e.map(|e| e.state.nonce.as_deref().or(e.attr("nonce")).unwrap_or("").to_string());
            Ok(vm.new_str(v.unwrap_or_default()))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let v = vm.to_text(arg(args, 0))?;
            if let Some(e) = core(vm).doc.element_mut(n) {
                e.state.nonce = Some(v);
            }
            Ok(Value::Undefined)
        },
    ),
    M::Attr("autofocus", "autofocus", Flag),
    M::Fn("focus", 0, |vm, this, args| {
        let n = element(vm, this)?;
        let still = flag(vm, arg(args, 0), "preventScroll")?;
        let look = match arg(args, 0) {
            Value::Obj(o) => {
                let key = vm.heap.key("focusVisible");
                let v = vm.get(o, key)?;
                (!v.is_undefined()).then(|| vm.truthy(v))
            }
            _ => None,
        };
        // Labels without a place in the order of focus pass it on.
        let n = if core(vm).doc.is_html(n, "label") {
            core(vm).settle_styles();
            let core = core(vm);
            let shown = core.styles.get(n).is_some_and(|s| s.display != Display::None);
            if shown && is_focusable(core, n) { n } else { labeled_control(core, n).unwrap_or(n) }
        } else {
            n
        };
        core(vm).focus_look = look;
        interact::focus_element(vm, n, !still);
        core(vm).focus_look = None;
        Ok(Value::Undefined)
    }),
    M::Fn("blur", 0, |vm, this, _| {
        let n = element(vm, this)?;
        if core(vm).focused == Some(n) {
            interact::set_focus(vm, None);
        }
        Ok(Value::Undefined)
    }),
];

const HTML_ELEMENT: &[M] = &[
    M::Attr("title", "title", Text),
    M::Attr("lang", "lang", Text),
    M::Attr("dir", "dir", Keyword(&["ltr", "rtl", "auto"], "", "")),
    M::Attr("accessKey", "accesskey", Text),
    M::Get("accessKeyLabel", |vm, this, _| {
        let n = element(vm, this)?;
        let key = core(vm).doc.attr(n, "accesskey").and_then(|k| k.split_ascii_whitespace().find(|k| k.chars().count() == 1));
        let label = key.map_or(String::new(), |k| format!("Alt+{}", k.to_uppercase()));
        string(vm, label)
    }),
    M::Attr("enterKeyHint", "enterkeyhint", Keyword(&["enter", "done", "go", "next", "previous", "search", "send"], "", "")),
    M::Attr("inputMode", "inputmode", Keyword(&["none", "text", "tel", "url", "email", "numeric", "decimal", "search"], "", "")),
    M::GetSet(
        "autocapitalize",
        |vm, this, _| {
            let n = element(vm, this)?;
            let core = core(vm);
            // Fields do what their form says.
            let own = |n: NodeId| core.doc.attr(n, "autocapitalize").filter(|v| !v.is_empty()).map(str::to_string);
            let fields = ["button", "fieldset", "input", "output", "select", "textarea"];
            let v = own(n).or_else(|| crate::forms::form_of(&core.doc, n).filter(|_| fields.iter().any(|f| core.doc.is_html(n, f))).and_then(own));
            let v = v.map(|v| match v.to_ascii_lowercase().as_str() {
                "off" | "none" => "none",
                "characters" => "characters",
                "words" => "words",
                _ => "sentences",
            });
            Ok(vm.new_str(v.unwrap_or("")))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let v = text(vm, args, 0)?;
            core(vm).set_attribute(n, "autocapitalize", &v);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::Attr("popover", "popover", Nullable),
    M::GetSet(
        "hidden",
        |vm, this, _| {
            let n = element(vm, this)?;
            Ok(match core(vm).doc.attr(n, "hidden").map(|v| v.eq_ignore_ascii_case("until-found")) {
                Some(true) => string(vm, "until-found")?,
                v => Value::Bool(v.is_some()),
            })
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let v = arg(args, 0);
            let later = matches!(v, Value::Str(_)) && vm.to_text(v)?.as_str().eq_ignore_ascii_case("until-found");
            if later || vm.truthy(v) {
                core(vm).set_attribute(n, "hidden", if later { "until-found" } else { "" });
            } else {
                core(vm).remove_attribute(n, rustium_dom::Namespace::Null, "hidden");
            }
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::Attr("inert", "inert", Flag),
    M::GetSet(
        "translate",
        |vm, this, _| {
            let n = element(vm, this)?;
            let doc = &core(vm).doc;
            let own = std::iter::successors(Some(n), |&n| doc.parent(n)).find_map(|n| doc.attr(n, "translate"));
            Ok(Value::Bool(!own.is_some_and(|v| v.eq_ignore_ascii_case("no"))))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let on = vm.truthy(arg(args, 0));
            core(vm).set_attribute(n, "translate", if on { "yes" } else { "no" });
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "draggable",
        |vm, this, _| {
            let n = element(vm, this)?;
            let core = core(vm);
            Ok(Value::Bool(match core.doc.attr(n, "draggable") {
                Some("true") => true,
                Some("false") => false,
                _ => is(core, n, "img") || (is(core, n, "a") && core.doc.attr(n, "href").is_some()),
            }))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let on = vm.truthy(arg(args, 0));
            core(vm).set_attribute(n, "draggable", if on { "true" } else { "false" });
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "spellcheck",
        |vm, this, _| {
            let n = element(vm, this)?;
            Ok(Value::Bool(core(vm).doc.attr(n, "spellcheck") != Some("false")))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let on = vm.truthy(arg(args, 0));
            core(vm).set_attribute(n, "spellcheck", if on { "true" } else { "false" });
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "contentEditable",
        |vm, this, _| {
            let n = element(vm, this)?;
            let v = core(vm).doc.attr(n, "contenteditable").map(str::to_ascii_lowercase);
            string(vm, match v.as_deref() {
                Some("" | "true") => "true",
                Some("false") => "false",
                Some("plaintext-only") => "plaintext-only",
                _ => "inherit",
            })
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let v = text(vm, args, 0)?.to_ascii_lowercase();
            match v.as_str() {
                "inherit" => drop(core(vm).remove_attribute(n, Namespace::Null, "contenteditable")),
                "true" | "false" | "plaintext-only" => core(vm).set_attribute(n, "contenteditable", &v),
                _ => {
                    let m = format!("The value provided ('{v}') is not one of 'true', 'false', 'plaintext-only', or 'inherit'.");
                    return Err(failed(vm, "SyntaxError", &m));
                }
            }
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::Get("isContentEditable", |vm, this, _| {
        let n = element(vm, this)?;
        Ok(Value::Bool(interact::is_editable(core(vm), n)))
    }),
    M::GetSet("innerText", get_inner_text, |vm, this, args| {
        let n = element(vm, this)?;
        let s = text_or_empty(vm, args, 0)?;
        set_inner_text(vm, n, &s);
        Ok(Value::Undefined)
    }),
    M::GetSet("outerText", get_inner_text, |vm, this, args| {
        let n = element(vm, this)?;
        let s = text_or_empty(vm, args, 0)?;
        let core = core(vm);
        let Some(p) = core.doc.parent(n) else {
            return Err(failed(vm, "NoModificationAllowedError", "The element has no parent."));
        };
        let mut f = text_fragment(core, &s);
        if core.doc.children(f).is_empty() {
            f = core.doc.create(NodeData::Text(String::new()));
        }
        let (prev, next) = (core.doc.prev_sibling(n), core.doc.next_sibling(n));
        core.remove(n);
        core.insert(p, f, next);
        // Text on both sides grows together with the new.
        let text_at = |core: &Core, n: Option<NodeId>| n.filter(|&n| matches!(core.doc.node(n).data, NodeData::Text(_)));
        let last = match next {
            Some(m) => core.doc.prev_sibling(m),
            None => core.doc.children(p).last().copied(),
        };
        for n in [last, prev] {
            let Some(a) = text_at(core, n) else { continue };
            let after = core.doc.next_sibling(a);
            let Some(b) = text_at(core, after) else { continue };
            let more = match &core.doc.node(b).data {
                NodeData::Text(t) => t.clone(),
                _ => continue,
            };
            let len = super::range::length(core, a);
            super::node::replace_data(core, a, len, 0, &more);
            core.remove(b);
        }
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::Fn("click", 0, |vm, this, _| {
        let n = element(vm, this)?;
        interact::click(vm, n);
        Ok(Value::Undefined)
    }),
];

const MEDIA_ATTRS: &[M] = &[
    M::Attr("src", "src", Url),
    M::Attr("crossOrigin", "crossorigin", CORS),
    M::Attr("preload", "preload", Keyword(&["none", "metadata", "auto"], "metadata", "metadata")),
    M::Attr("loading", "loading", LOADING),
    M::Attr("autoplay", "autoplay", Flag),
    M::Attr("loop", "loop", Flag),
    M::Attr("controls", "controls", Flag),
    M::Attr("defaultMuted", "muted", Flag),
];

macro_rules! texts {
    ($class:expr, $($name:literal $attr:literal),* $(,)?) => {
        Def { class: $class, ctor: None, members: &[$(M::Attr($name, $attr, Text)),*] }
    };
}

/// A new element made by `new Image()` and its like.
fn make(vm: &mut Vm, name: &str, attrs: &[(&str, Value)]) -> Res {
    let n = core(vm).doc.create_element(Namespace::Html, name, Vec::new());
    for &(k, v) in attrs {
        if !v.is_undefined() {
            let v = vm.to_text(v)?;
            core(vm).set_attribute(n, k, &v);
        }
    }
    settle(vm);
    Ok(wrap(vm, n))
}

pub(super) fn install(vm: &mut Vm) {
    let global = vm.global;
    let image: Native = |vm, _, args| make(vm, "img", &[("width", arg(args, 0)), ("height", arg(args, 1))]);
    let audio: Native = |vm, _, args| make(vm, "audio", &[("preload", Value::Undefined), ("src", arg(args, 0))]);
    let option: Native = |vm, _, args| {
        let o = make(vm, "option", &[("value", arg(args, 1))])?;
        let n = element(vm, o)?;
        if !arg(args, 0).is_undefined() {
            let s = text(vm, args, 0)?;
            node::set_text(core(vm), n, &s);
        }
        if vm.truthy(arg(args, 2)) {
            core(vm).set_attribute(n, "selected", "");
        }
        if !arg(args, 3).is_undefined() {
            let on = vm.truthy(arg(args, 3));
            put_selected(core(vm), n, on);
        }
        Ok(o)
    };
    for (name, class, f) in [("Image", c::HTML_IMAGE, image), ("Audio", c::HTML_AUDIO, audio), ("Option", c::HTML_OPTION, option)] {
        let ctor = vm.new_native_with(name, 0, f, Vec::new(), true);
        let proto = js(vm).protos[class as usize];
        vm.constant(ctor, "prototype", proto, 0);
        vm.constant(global, name, ctor, WC);
    }
}

const BLOCKING: M = M::GetSet(
    "blocking",
    |vm, this, _| {
        let n = element(vm, this)?;
        Ok(token_list(vm, n, "blocking", 28))
    },
    |vm, this, args| put_tokens(vm, this, args, "blocking"),
);
const fn def(class: u32, members: &'static [M]) -> Def {
    Def { class, ctor: None, members }
}

const CELL_ATTRS: &[M] = &[
    M::Attr("colSpan", "colspan", Clamped(1, 1, 1000)),
    M::Attr("rowSpan", "rowspan", Clamped(0, 1, 65534)),
    M::Attr("headers", "headers", Text),
    M::Attr("scope", "scope", Keyword(&["row", "col", "rowgroup", "colgroup"], "", "")),
    M::Attr("abbr", "abbr", Text),
    M::Attr("align", "align", Text),
    M::Attr("vAlign", "valign", Text),
    M::Attr("width", "width", Text),
    M::Attr("height", "height", Text),
    M::Attr("bgColor", "bgcolor", Text),
    M::Attr("noWrap", "nowrap", Flag),
    M::Attr("axis", "axis", Text),
];

pub(super) const DEFS: &[Def] = &[
    def(c::HTML_ELEMENT, ANY),
    def(c::SVG_ELEMENT, ANY),
    def(c::MATHML_ELEMENT, ANY),
    def(c::HTML_ELEMENT, HTML_ELEMENT),
    def(c::HTML_INPUT, INPUT),
    def(c::HTML_INPUT, SELECTION),
    def(c::HTML_TEXT_AREA, TEXTAREA),
    def(c::HTML_TEXT_AREA, SELECTION),
    def(c::HTML_BUTTON, BUTTON),
    def(c::HTML_SELECT, SELECT),
    def(c::HTML_OPTION, OPTION),
    def(c::HTML_FORM, FORM),
    def(c::HTML_ANCHOR, HYPERLINK),
    def(
        c::HTML_ANCHOR,
        &[
            M::Attr("hreflang", "hreflang", Text),
            M::Attr("type", "type", Text),
            M::Attr("name", "name", Text),
            M::Attr("charset", "charset", Text),
            M::Attr("coords", "coords", Text),
            M::Attr("rev", "rev", Text),
            M::Attr("shape", "shape", Text),
            M::Attr("hrefTranslate", "hreftranslate", Text),
            M::GetSet("text", get_text_member, set_text_member),
        ],
    ),
    def(c::HTML_AREA, HYPERLINK),
    def(c::HTML_AREA, &[M::Attr("noHref", "nohref", Flag), M::Attr("hreflang", "hreflang", Text)]),
    texts!(c::HTML_AREA, "alt" "alt", "coords" "coords", "shape" "shape"),
    def(c::HTML_IMAGE, IMAGE),
    def(c::HTML_SCRIPT, SCRIPT),
    def(
        c::HTML_LABEL,
        &[
            M::Attr("htmlFor", "for", Text),
            M::Get("control", |vm, this, _| {
                let n = html(vm, this, &["label"])?;
                let core_ = core(vm);
                let r = labeled_control(core_, n).map(|c| super::event::retarget(core_, c, Some(n)));
                Ok(wrap_opt(vm, r))
            }),
            M::Get("form", |vm, this, _| {
                let n = html(vm, this, &["label"])?;
                let core_ = core(vm);
                let f = labeled_control(core_, n).and_then(|c| shown_form(core_, c, n));
                Ok(wrap_opt(vm, f))
            }),
        ],
    ),
    def(
        c::HTML_FIELD_SET,
        &[
            M::Attr("disabled", "disabled", Flag),
            M::Attr("name", "name", Text),
            M::Get("type", |vm, _, _| string(vm, "fieldset")),
            FORM_OWNER,
            M::Get("elements", |vm, this, _| {
                let n = html(vm, this, &["fieldset"])?;
                Ok(same(vm, n, 22, |vm| {
                    new_collection(vm, c::HTML_COLLECTION, Items::Where(n, |core, n| {
                        ["button", "fieldset", "input", "object", "output", "select", "textarea"].iter().any(|x| is(core, n, x))
                            || core.doc.element(n).is_some_and(is_face)
                    }))
                }))
            }),
        ],
    ),
    def(c::HTML_LEGEND, &[LEGEND_FORM, M::Attr("align", "align", Text)]),
    def(c::HTML_OPT_GROUP, &[M::Attr("disabled", "disabled", Flag), M::Attr("label", "label", Text)]),
    def(
        c::HTML_OUTPUT,
        &[
            M::Attr("name", "name", Text),
            M::Get("type", |vm, _, _| string(vm, "output")),
            M::GetSet("value", get_value, |vm, this, args| {
                let n = html(vm, this, &["output"])?;
                let old = output_default(core(vm), n);
                if let Some(e) = core(vm).doc.element_mut(n) {
                    e.state.value = Some(old);
                }
                set_text_member(vm, this, args)
            }),
            M::GetSet(
                "defaultValue",
                |vm, this, _| {
                    let n = html(vm, this, &["output"])?;
                    let v = output_default(core(vm), n);
                    string(vm, v)
                },
                |vm, this, args| {
                    let n = html(vm, this, &["output"])?;
                    if core(vm).doc.element(n).is_some_and(|e| e.state.value.is_none()) {
                        return set_text_member(vm, this, args);
                    }
                    let v = text(vm, args, 0)?;
                    if let Some(e) = core(vm).doc.element_mut(n) {
                        e.state.value = Some(v);
                    }
                    Ok(Value::Undefined)
                },
            ),
            M::GetSet(
                "htmlFor",
                |vm, this, _| {
                    let n = html(vm, this, &["output"])?;
                    Ok(token_list(vm, n, "for", 24))
                },
                |vm, this, args| {
                    let n = html(vm, this, &["output"])?;
                    let v = text(vm, args, 0)?;
                    core(vm).set_attribute(n, "for", &v);
                    Ok(Value::Undefined)
                },
            ),
            FORM_OWNER,
            LABELS,
        ],
    ),
    def(
        c::HTML_PROGRESS,
        &[
            M::Attr("max", "max", Float(1.0)),
            M::Attr("value", "value", Float(0.0)),
            M::Get("position", |vm, this, _| {
                let n = html(vm, this, &["progress"])?;
                let get = |vm: &mut Vm, a: &str| core(vm).doc.attr(n, a).and_then(parse_float);
                let max = get(vm, "max").filter(|m| *m > 0.0).unwrap_or(1.0);
                Ok(Value::Num(get(vm, "value").map_or(-1.0, |v| v.clamp(0.0, max) / max)))
            }),
            LABELS,
        ],
    ),
    def(c::SVG_A, &[REL_LIST]),
    def(
        c::HTML_METER,
        &[
            M::Attr("max", "max", Float(1.0)),
            M::Attr("value", "value", Float(0.0)),
            M::Attr("min", "min", Float(0.0)),
            M::Attr("low", "low", Float(0.0)),
            M::Attr("high", "high", Float(1.0)),
            M::Attr("optimum", "optimum", Float(0.5)),
            LABELS,
        ],
    ),
    def(
        c::HTML_LINK,
        &[
            M::Attr("href", "href", Url),
            M::Attr("crossOrigin", "crossorigin", CORS),
            M::Attr("rel", "rel", Text),
            REL_LIST,
            M::Attr("media", "media", Text),
            M::Attr("integrity", "integrity", Text),
            M::Attr("hreflang", "hreflang", Text),
            M::Attr("type", "type", Text),
            M::Attr("as", "as", Keyword(crate::ahead::DESTINATIONS, "", "")),
            M::Attr("referrerPolicy", "referrerpolicy", Keyword(REFERRERS, "", "")),
            M::Attr("fetchPriority", "fetchpriority", Keyword(&["high", "low", "auto"], "auto", "auto")),
            M::Attr("imageSrcset", "imagesrcset", Text),
            M::Attr("imageSizes", "imagesizes", Text),
            M::Attr("disabled", "disabled", Flag),
            M::GetSet(
                "sizes",
                |vm, this, _| {
                    let n = html(vm, this, &["link"])?;
                    Ok(token_list(vm, n, "sizes", 25))
                },
                |vm, this, args| put_tokens(vm, this, args, "sizes"),
            ),
        ],
    ),
    def(c::HTML_STYLE, &[BLOCKING]),
    def(c::HTML_LINK, &[BLOCKING]),
    def(c::HTML_SCRIPT, &[BLOCKING]),
    texts!(c::HTML_LINK, "charset" "charset", "rev" "rev", "target" "target"),
    texts!(c::HTML_STYLE, "media" "media", "type" "type"),
    texts!(c::HTML_META, "name" "name", "httpEquiv" "http-equiv", "content" "content", "media" "media", "scheme" "scheme"),
    def(c::HTML_BASE, &[
        M::GetSet(
            "href",
            |vm, this, _| {
                let n = html(vm, this, &["base"])?;
                let core = core(vm);
                let v = core.doc.attr(n, "href").unwrap_or("");
                let s = core.url.join(v).map_or(v.to_string(), |u| u.to_string());
                string(vm, s)
            },
            |vm, this, args| {
                let n = html(vm, this, &["base"])?;
                let v = text(vm, args, 0)?;
                core(vm).set_attribute(n, "href", &v);
                settle(vm);
                Ok(Value::Undefined)
            },
        ),
        M::Attr("target", "target", Text),
    ]),
    def(c::HTML_TITLE, &[M::GetSet("text", get_text_member, set_text_member)]),
    def(c::HTML_BODY, &[
        M::Attr("text", "text", Text),
        M::Attr("link", "link", Text),
        M::Attr("vLink", "vlink", Text),
        M::Attr("aLink", "alink", Text),
        M::Attr("bgColor", "bgcolor", Text),
        M::Attr("background", "background", Text),
    ]),
    def(c::HTML_OL, &[
        M::Attr("reversed", "reversed", Flag),
        M::Attr("start", "start", Int(1)),
        M::Attr("type", "type", Text),
        M::Attr("compact", "compact", Flag),
    ]),
    def(c::HTML_UL, &[M::Attr("type", "type", Text), M::Attr("compact", "compact", Flag)]),
    def(c::HTML_LI, &[M::Attr("value", "value", Int(0)), M::Attr("type", "type", Text)]),
    def(c::HTML_DL, &[M::Attr("compact", "compact", Flag)]),
    def(c::HTML_MENU, &[M::Attr("compact", "compact", Flag)]),
    def(c::HTML_DETAILS, &[M::Attr("open", "open", Flag), M::Attr("name", "name", Text)]),
    def(c::HTML_DIALOG, &[M::Attr("open", "open", Flag)]),
    texts!(c::HTML_DATA, "value" "value"),
    texts!(c::HTML_TIME, "dateTime" "datetime"),
    def(c::HTML_MOD, &[M::Attr("cite", "cite", Url), M::Attr("dateTime", "datetime", Text)]),
    def(c::HTML_QUOTE, &[M::Attr("cite", "cite", Url)]),
    texts!(c::HTML_DIV, "align" "align"),
    texts!(c::HTML_P, "align" "align"),
    texts!(c::HTML_HEADING, "align" "align"),
    texts!(c::HTML_CAPTION, "align" "align"),
    texts!(c::HTML_BR, "clear" "clear"),
    def(c::HTML_PRE, &[M::Attr("width", "width", Int(0))]),
    texts!(c::HTML_HR, "align" "align", "color" "color", "size" "size", "width" "width"),
    def(c::HTML_HR, &[M::Attr("noShade", "noshade", Flag)]),
    texts!(c::HTML_FONT, "color" "color", "face" "face", "size" "size"),
    texts!(c::HTML_HTML, "version" "version"),
    def(c::HTML_MAP, &[M::Attr("name", "name", Text), M::Get("areas", |vm, this, _| {
        let n = html(vm, this, &["map"])?;
        Ok(same(vm, n, 26, |vm| new_collection(vm, c::HTML_COLLECTION, Items::Where(n, |core, n| is(core, n, "area")))))
    })]),
    def(c::HTML_GEOLOCATION, &[
        M::Attr("accuracymode", "accuracymode", Keyword(&["precise", "approximate"], "approximate", "approximate")),
        M::Attr("autolocate", "autolocate", Flag),
        M::Attr("watch", "watch", Flag),
    ]),
    def(c::HTML_INSTALL, &[M::Attr("manifest", "manifest", Url), M::Attr("manifestId", "manifestid", Url)]),
    def(c::HTML_DATA_LIST, &[M::Get("options", |vm, this, _| {
        let n = html(vm, this, &["datalist"])?;
        Ok(same(vm, n, 21, |vm| new_collection(vm, c::HTML_COLLECTION, Items::Where(n, |core, n| is(core, n, "option")))))
    })]),
    def(c::HTML_TEMPLATE, &[
        M::Get("content", |vm, this, _| {
            let n = html(vm, this, &["template"])?;
            let f = core(vm).doc.element(n).and_then(|e| e.template);
            Ok(wrap_opt(vm, f))
        }),
        M::Attr("shadowRootMode", "shadowrootmode", Keyword(&["open", "closed"], "", "")),
        M::Attr("shadowRootDelegatesFocus", "shadowrootdelegatesfocus", Flag),
        M::Attr("shadowRootSlotAssignment", "shadowrootslotassignment", Keyword(&["named", "manual"], "named", "named")),
        M::Attr("shadowRootCustomElementRegistry", "shadowrootcustomelementregistry", Text),
        M::Attr("htmlFor", "for", Text),
        M::Attr("shadowRootReferenceTarget", "shadowrootreferencetarget", Nullable),
        M::Attr("shadowRootClonable", "shadowrootclonable", Flag),
        M::Attr("shadowRootSerializable", "shadowrootserializable", Flag),
    ]),
    def(c::HTML_SLOT, &[
        M::Attr("name", "name", Text),
        M::Fn("assignedNodes", 0, |vm, this, args| assigned(vm, this, args, false)),
        M::Fn("assignedElements", 0, |vm, this, args| assigned(vm, this, args, true)),
        M::Fn("assign", 0, |vm, this, args| {
            let n = html(vm, this, &["slot"])?;
            let mut nodes: Vec<NodeId> = Vec::new();
            for i in 0..args.len() {
                let n = node_arg(vm, args, i)?;
                if !nodes.contains(&n) {
                    nodes.push(n);
                }
            }
            let core = core(vm);
            core.doc.manual_slots.values_mut().for_each(|l| l.retain(|x| !nodes.contains(x)));
            core.doc.manual_slots.insert(n, nodes);
            core.doc.slots_changed();
            core.mark(crate::core::Dirty::Style);
            core.slots_given();
            settle(vm);
            Ok(Value::Undefined)
        }),
    ]),
    def(c::HTML_CELL, CELL_ATTRS),
    texts!(c::HTML_CELL, "ch" "char", "chOff" "charoff"),
    texts!(c::HTML_COL, "ch" "char", "chOff" "charoff"),
    texts!(c::HTML_ROW, "ch" "char", "chOff" "charoff", "align" "align", "vAlign" "valign", "bgColor" "bgcolor"),
    texts!(c::HTML_SECTION, "ch" "char", "chOff" "charoff", "align" "align", "vAlign" "valign"),
    def(c::HTML_COL, &[M::Attr("span", "span", Clamped(1, 1, 1000)), M::Attr("align", "align", Text), M::Attr("width", "width", Text), M::Attr("vAlign", "valign", Text)]),
    texts!(
        c::HTML_TABLE, "align" "align", "border" "border", "frame" "frame", "rules" "rules", "summary" "summary",
        "width" "width", "bgColor" "bgcolor", "cellPadding" "cellpadding", "cellSpacing" "cellspacing"
    ),
    def(c::HTML_MEDIA, MEDIA_ATTRS),
    def(c::HTML_TRACK, &[
        M::Attr("kind", "kind", Keyword(&["subtitles", "captions", "descriptions", "chapters", "metadata"], "subtitles", "metadata")),
        M::Attr("src", "src", Url),
        M::Attr("srclang", "srclang", Text),
        M::Attr("label", "label", Text),
        M::Attr("default", "default", Flag),
    ]),
    def(c::HTML_VIDEO, &[
        M::Attr("width", "width", Count(0)),
        M::Attr("height", "height", Count(0)),
        M::Attr("poster", "poster", Url),
        M::Attr("playsInline", "playsinline", Flag),
        M::Attr("disablePictureInPicture", "disablepictureinpicture", Flag),
    ]),
    def(c::HTML_SOURCE, &[
        M::Attr("src", "src", Url),
        M::Attr("type", "type", Text),
        M::Attr("srcset", "srcset", Text),
        M::Attr("sizes", "sizes", Text),
        M::Attr("media", "media", Text),
        M::Attr("width", "width", Count(0)),
        M::Attr("height", "height", Count(0)),
    ]),
    def(c::HTML_IFRAME, &[
        M::Attr("src", "src", Url),
        M::Attr("srcdoc", "srcdoc", Text),
        M::Attr("name", "name", Text),
        M::Attr("allow", "allow", Text),
        M::Attr("allowFullscreen", "allowfullscreen", Flag),
        M::Attr("width", "width", Text),
        M::Attr("height", "height", Text),
        M::Attr("referrerPolicy", "referrerpolicy", Keyword(REFERRERS, "", "")),
        M::Attr("loading", "loading", LOADING),
        M::Attr("align", "align", Text),
        M::Attr("scrolling", "scrolling", Text),
        M::Attr("frameBorder", "frameborder", Text),
        M::Attr("marginHeight", "marginheight", Text),
        M::Attr("marginWidth", "marginwidth", Text),
        M::GetSet("sandbox", |vm, this, _| {
            let n = html(vm, this, &["iframe"])?;
            Ok(token_list(vm, n, "sandbox", 27))
        }, |vm, this, args| {
            let n = html(vm, this, &["iframe"])?;
            let v = text(vm, args, 0)?;
            core(vm).set_attribute(n, "sandbox", &v);
            settle(vm);
            Ok(Value::Undefined)
        }),
    ]),
    def(c::HTML_IFRAME, &[
        M::Attr("longDesc", "longdesc", Url),
        M::Attr("csp", "csp", Text),
        M::Attr("credentialless", "credentialless", Flag),
        M::Attr("allowPaymentRequest", "allowpaymentrequest", Flag),
    ]),
    def(c::HTML_FRAME, &[
        M::Attr("name", "name", Text),
        M::Attr("scrolling", "scrolling", Text),
        M::Attr("src", "src", Url),
        M::Attr("frameBorder", "frameborder", Text),
        M::Attr("longDesc", "longdesc", Url),
        M::Attr("noResize", "noresize", Flag),
        M::Attr("marginHeight", "marginheight", Text),
        M::Attr("marginWidth", "marginwidth", Text),
    ]),
    texts!(c::HTML_FRAME_SET, "cols" "cols", "rows" "rows"),
    def(c::HTML_DIRECTORY, &[M::Attr("compact", "compact", Flag)]),
    def(c::HTML_MARQUEE, &[
        M::Fn("start", 0, |vm, this, _| roll(vm, this)),
        M::Fn("stop", 0, |vm, this, _| roll(vm, this)),
        M::Attr("behavior", "behavior", Keyword(&["scroll", "slide", "alternate"], "scroll", "scroll")),
        M::Attr("bgColor", "bgcolor", Text),
        M::Attr("direction", "direction", Keyword(&["left", "right", "up", "down"], "left", "left")),
        M::Attr("height", "height", Text),
        M::Attr("hspace", "hspace", Count(0)),
        M::Attr("loop", "loop", Int(-1)),
        M::Attr("scrollAmount", "scrollamount", Count(6)),
        M::Attr("scrollDelay", "scrolldelay", Count(85)),
        M::Attr("trueSpeed", "truespeed", Flag),
        M::Attr("vspace", "vspace", Count(0)),
        M::Attr("width", "width", Text),
    ]),
    def(c::HTML_EMBED, &[
        M::Attr("name", "name", Text),
        M::Attr("align", "align", Text),
        M::Attr("src", "src", Url),
        M::Attr("type", "type", Text),
        M::Attr("width", "width", Text),
        M::Attr("height", "height", Text),
    ]),
    texts!(c::HTML_OBJECT, "align" "align", "archive" "archive", "border" "border", "code" "code", "codeType" "codetype", "standby" "standby"),
    def(c::HTML_OBJECT, &[
        M::Attr("codeBase", "codebase", Url),
        M::Attr("declare", "declare", Flag),
        M::Attr("hspace", "hspace", Count(0)),
        M::Attr("vspace", "vspace", Count(0)),
        M::Attr("data", "data", Url),
        M::Attr("type", "type", Text),
        M::Attr("name", "name", Text),
        M::Attr("width", "width", Text),
        M::Attr("height", "height", Text),
        M::Attr("useMap", "usemap", Text),
        FORM_OWNER,
    ]),
    texts!(c::HTML_PARAM, "name" "name", "value" "value", "type" "type", "valueType" "valuetype"),
    def(c::HTML_CANVAS, &[M::Attr("width", "width", Count(300)), M::Attr("height", "height", Count(150))]),
];

fn assigned(vm: &mut Vm, this: Value, args: &[Value], elements: bool) -> Res {
    fn flatten(core: &Core, slot: NodeId, out: &mut Vec<NodeId>) {
        let mut l = core.doc.slotted(slot);
        if l.is_empty() {
            l = core.doc.children(slot).to_vec();
        }
        for n in l {
            if is(core, n, "slot") && core.doc.shadow(core.doc.root(n)).is_some() {
                flatten(core, n, out);
            } else {
                out.push(n);
            }
        }
    }
    let n = html(vm, this, &["slot"])?;
    let flat = flag(vm, arg(args, 0), "flatten")?;
    let core = core(vm);
    let mut list = Vec::new();
    if flat && core.doc.shadow(core.doc.root(n)).is_some() {
        flatten(core, n, &mut list);
    } else {
        list = core.doc.slotted(n);
    }
    list.retain(|&n| match core.doc.node(n).data {
        NodeData::Element(_) => true,
        NodeData::Text(_) => !elements,
        _ => false,
    });
    let list = wrap_all(vm, &list);
    Ok(Value::Obj(vm.new_array(list)))
}
