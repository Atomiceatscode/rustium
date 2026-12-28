//! `RegExp`.

use crate::atoms as a;
use crate::heap::*;
use crate::regex::{Caps, Regex, NONE};
use crate::string::{Str, StrBuf};
use crate::vm::*;
use std::rc::Rc;

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::RegExp, P::Object);
    let c = vm.class("RegExp", 2, regexp, P::RegExp);
    vm.set_intrinsic(P::RegExpCtor, c);
    vm.species(c);
    vm.method(c, "escape", 1, escape);
    legacy(vm, c);
    let exec = vm.method(p, "exec", 1, |vm, this, args| {
        let o = this_regexp(vm, this, "exec")?;
        let s = vm.to_string(arg(args, 0))?;
        vm.builtin_exec(o, s)
    });
    vm.set_intrinsic(P::RegExpExec, exec);
    vm.method(p, "compile", 2, |vm, this, args| {
        let o = this_regexp(vm, this, "compile")?;
        let (mut pattern, mut flags) = (arg(args, 0), arg(args, 1));
        if let Value::Obj(x) = pattern {
            if let Kind::RegExp { source, flags: f, .. } = vm.heap[x].kind {
                if !flags.is_undefined() {
                    return Err(vm.type_error("Invalid flags"));
                }
                (pattern, flags) = (Value::Str(source), Value::Str(f));
            }
        }
        vm.init_regexp(o, pattern, flags)?;
        Ok(this)
    });
    vm.method(p, "test", 1, |vm, this, args| {
        if this.as_obj().is_none() {
            return vm.incompatible("RegExp.prototype.test", this);
        }
        let s = vm.to_string(arg(args, 0))?;
        if let Value::Obj(o) = this {
            if vm.is_plain_regexp(o) {
                let s = vm.heap.str(s);
                return Ok(vm.exec_raw(o, &s)?.is_some().into());
            }
        }
        Ok((!matches!(vm.regexp_exec(this, s)?, Value::Null)).into())
    });
    vm.method(p, "toString", 0, |vm, this, _| {
        let Value::Obj(o) = this else { return vm.incompatible("RegExp.prototype.toString", this) };
        let source = vm.get(o, a::SOURCE)?;
        let source = vm.to_str(source)?;
        let flags = vm.get(o, a::FLAGS)?;
        let flags = vm.to_str(flags)?;
        vm.join(&["/".into(), source, "/".into(), flags], &Str::empty())
    });
    vm.symbol_method(p, SYM_MATCH, 1, symbol_match);
    vm.symbol_method(p, SYM_MATCH_ALL, 1, match_all);
    vm.symbol_method(p, SYM_REPLACE, 2, replace);
    vm.symbol_method(p, SYM_SEARCH, 1, search);
    vm.symbol_method(p, SYM_SPLIT, 2, split);

    vm.getter(p, "source", |vm, this, _| {
        if let Value::Obj(o) = this {
            if let Kind::RegExp { source, .. } = vm.heap[o].kind {
                let s = vm.heap.str(source);
                return Ok(vm.new_str(source_text(&s)));
            }
            if o == vm.p(P::RegExp) {
                return Ok(vm.new_str("(?:)"));
            }
        }
        vm.incompatible("RegExp.prototype.source getter", this)
    });
    vm.getter(p, "flags", |vm, this, _| {
        let Value::Obj(o) = this else { return vm.incompatible("RegExp.prototype.flags getter", this) };
        let mut out = String::new();
        for (name, c) in FLAGS {
            let k = vm.heap.key(name);
            let v = vm.get(o, k)?;
            if vm.truthy(v) {
                out.push(*c);
            }
        }
        Ok(vm.new_str(out))
    });
    macro_rules! flags {
        ($($name:literal $c:literal)*) => { $(
            vm.getter(p, $name, |vm, this, _| {
                if let Value::Obj(o) = this {
                    if let Kind::RegExp { flags, .. } = vm.heap[o].kind {
                        return Ok(vm.heap.str(flags).units().any(|u| u == $c as u16).into());
                    }
                    if o == vm.p(P::RegExp) {
                        return Ok(Value::Undefined);
                    }
                }
                vm.incompatible(concat!("RegExp.prototype.", $name, " getter"), this)
            });
        )* };
    }
    flags! {
        "dotAll" 's' "global" 'g' "hasIndices" 'd' "ignoreCase" 'i' "multiline" 'm' "sticky" 'y' "unicode" 'u'
        "unicodeSets" 'v'
    }
    vm.regexp_proto_shape = vm.heap[p].shape;

    let i = vm.new_proto(P::RegExpStringIterator, P::Iterator);
    vm.method(i, "next", 0, iterator_next);
    vm.tag(i, "RegExp String Iterator");
}

const FLAGS: &[(&str, char)] = &[
    ("hasIndices", 'd'),
    ("global", 'g'),
    ("ignoreCase", 'i'),
    ("multiline", 'm'),
    ("dotAll", 's'),
    ("unicode", 'u'),
    ("unicodeSets", 'v'),
    ("sticky", 'y'),
];

/// The pattern in a form that can stand between slashes.
fn source_text(s: &Str) -> Str {
    if s.is_empty() {
        return "(?:)".into();
    }
    let mut out = StrBuf::new();
    let (mut class, mut escaped) = (false, false);
    for u in s.units() {
        match u {
            0x0a | 0x0d | 0x2028 | 0x2029 => {
                out.push_str(match (u, escaped) {
                    (0x0a, false) => "\\n",
                    (0x0a, true) => "n",
                    (0x0d, false) => "\\r",
                    (0x0d, true) => "r",
                    (0x2028, false) => "\\u2028",
                    (0x2028, true) => "u2028",
                    (_, false) => "\\u2029",
                    (_, true) => "u2029",
                });
                escaped = false;
                continue;
            }
            0x2f if !class && !escaped => out.push_str("\\"),
            0x5b if !escaped => class = true,
            0x5d if !escaped => class = false,
            _ => {}
        }
        out.push(u);
        escaped = u == 0x5c && !escaped;
    }
    out.finish()
}

fn escape(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Str(s) = arg(args, 0) else { return Err(vm.type_error("Argument must be a string")) };
    let s = vm.heap.str(s);
    let mut out = StrBuf::new();
    let mut i = 0;
    while i < s.len() {
        let (c, n) = s.code_point(i);
        let ch = char::from_u32(c);
        match ch {
            Some(x) if i == 0 && x.is_ascii_alphanumeric() => out.push_str(&format!("\\x{c:02x}")),
            Some(x) if "^$\\.*+?()[]{}|/".contains(x) => {
                out.push_str("\\");
                out.push(c as u16);
            }
            Some('\t') => out.push_str("\\t"),
            Some('\n') => out.push_str("\\n"),
            Some('\u{b}') => out.push_str("\\v"),
            Some('\u{c}') => out.push_str("\\f"),
            Some('\r') => out.push_str("\\r"),
            Some(x) if ",-=<>#&!%:;@~'`\"".contains(x) || c < 256 && crate::string::is_space(c as u16) => {
                out.push_str(&format!("\\x{c:02x}"));
            }
            _ if n == 1 && (crate::string::is_space(c as u16) || (0xd800..0xe000).contains(&c)) => {
                out.push_str(&format!("\\u{c:04x}"));
            }
            _ => out.push_js(&s.slice(i, i + n)),
        }
        i += n;
    }
    Ok(vm.new_str(out.finish()))
}

fn legacy(vm: &mut Vm, c: ObjId) {
    // They work on the constructor itself, not on classes that extend it.
    fn check(vm: &mut Vm, this: Value) -> Res<()> {
        let p = vm.p(P::RegExp);
        let own = vm.slot(p, a::CONSTRUCTOR.into()).map(|p| p.value);
        match (this, own) {
            (Value::Obj(x), Some(Value::Obj(y))) if x == y => Ok(()),
            _ => Err(vm.type_error("Receiver is not the RegExp constructor")),
        }
    }
    macro_rules! group {
        ($($name:literal $i:literal)*) => { $(
            vm.getter(c, $name, |vm, this, _| {
                check(vm, this)?;
                let v = match &vm.last_match {
                    Some((s, caps)) if caps.len() > $i * 2 && caps[$i * 2] != NONE => s.slice(caps[$i * 2], caps[$i * 2 + 1]),
                    _ => Str::empty(),
                };
                Ok(vm.new_str(v))
            });
        )* };
    }
    group! { "$1" 1 "$2" 2 "$3" 3 "$4" 4 "$5" 5 "$6" 6 "$7" 7 "$8" 8 "$9" 9 "lastMatch" 0 "$&" 0 }
    macro_rules! part {
        ($($name:literal |$s:ident, $c:ident| $e:expr;)*) => { $(
            vm.define_getter_setter(c, $name, |vm, this, _| {
                check(vm, this)?;
                let v = match &vm.last_match {
                    Some(($s, $c)) => $e,
                    None => Str::empty(),
                };
                Ok(vm.new_str(v))
            }, |vm, this, _| check(vm, this).map(|_| Value::Undefined));
            if !matches!($name, "input" | "$_") {
                let key = vm.heap.key($name);
                if let Some(old) = vm.slot(c, key) {
                    let get = vm.accessor_parts(old.value).0;
                    let v = vm.accessor(get, Value::Undefined);
                    vm.put(c, key, v, C | ACCESSOR);
                }
            }
        )* };
    }
    part! {
        "leftContext" |s, c| s.slice(0, c[0]);
        "$`" |s, c| s.slice(0, c[0]);
        "rightContext" |s, c| s.slice(c[1], s.len());
        "$'" |s, c| s.slice(c[1], s.len());
        "lastParen" |s, c| match c[c.len() - 2..] { [f, t] if c.len() > 2 && f != NONE => s.slice(f, t), _ => Str::empty() };
        "$+" |s, c| match c[c.len() - 2..] { [f, t] if c.len() > 2 && f != NONE => s.slice(f, t), _ => Str::empty() };
        "input" |s, _c| s.clone();
        "$_" |s, _c| s.clone();
    }
}

impl Vm {
    pub fn is_regexp(&mut self, v: Value) -> Res<bool> {
        let Value::Obj(o) = v else { return Ok(false) };
        let m = self.get(o, PropKey::Sym(SYM_MATCH))?;
        if !m.is_undefined() {
            return Ok(self.truthy(m));
        }
        Ok(matches!(self.heap[o].kind, Kind::RegExp { .. }))
    }

    pub fn new_regexp(&mut self, pattern: Str, flags: Str) -> Res {
        let proto = self.p(P::RegExp);
        let (p, f) = (self.new_str(pattern), self.new_str(flags));
        self.alloc_regexp(proto, p, f)
    }
    fn alloc_regexp(&mut self, proto: ObjId, pattern: Value, flags: Value) -> Res {
        let o = self.new_with(Some(proto), Kind::Ordinary);
        self.put(o, a::LAST_INDEX.into(), Value::Num(0.0), W);
        self.init_regexp(o, pattern, flags)?;
        Ok(Value::Obj(o))
    }
    /// RegExpInitialize (§22.2.3.3).
    fn init_regexp(&mut self, o: ObjId, pattern: Value, flags: Value) -> Res<()> {
        let empty = self.atom_value(a::EMPTY);
        let source = if pattern.is_undefined() { empty } else { Value::Str(self.to_string(pattern)?) };
        let flags = if flags.is_undefined() { empty } else { Value::Str(self.to_string(flags)?) };
        let key = (self.text(source), self.text(flags));
        let regex = match self.regex_cache.get(&key) {
            Some(r) => r.clone(),
            None => {
                let r = match Regex::new(&key.0, &key.1) {
                    Ok(r) => Rc::new(r),
                    Err(e) if e == "Invalid flags" => {
                        return Err(self.syntax_error(format!("Invalid flags supplied to RegExp constructor '{}'", key.1)));
                    }
                    Err(e) => return Err(self.syntax_error(format!("Invalid regular expression: /{}/{}: {e}", key.0, key.1))),
                };
                if self.regex_cache.len() > 500 {
                    self.regex_cache.clear();
                }
                self.regex_cache.insert(key, r.clone());
                r
            }
        };
        let (Value::Str(source), Value::Str(flags)) = (source, flags) else { return Ok(()) };
        self.heap[o].kind = Kind::RegExp { source, flags, regex };
        self.set(o, a::LAST_INDEX, Value::Num(0.0))
    }

    /// Whether nobody has changed how this regular expression works.
    fn is_plain_regexp(&self, o: ObjId) -> bool {
        let p = self.p(P::RegExp);
        let shape = self.heap.shapes.get(self.heap[o].shape);
        let exec = self.heap.shapes.find(self.heap[p].shape, a::EXEC.into());
        matches!(self.heap[o].kind, Kind::RegExp { .. })
            && shape.proto == Some(p)
            && shape.len == 1
            && self.heap[p].shape == self.regexp_proto_shape
            && exec.is_some_and(|(s, _)| matches!(self.heap[p].slots[s], Value::Obj(f) if f == self.p(P::RegExpExec)))
    }
    fn regex(&self, o: ObjId) -> Option<Rc<Regex>> {
        match &self.heap[o].kind {
            Kind::RegExp { regex, .. } => Some(regex.clone()),
            _ => None,
        }
    }

    /// Matches at or after `lastIndex`, which is updated.
    fn exec_raw(&mut self, o: ObjId, s: &Str) -> Res<Option<Caps>> {
        let Some(re) = self.regex(o) else { return Ok(None) };
        let mut last = match self.heap[o].slots.first() {
            // Always the first property.
            Some(Value::Num(n)) if *n >= 0.0 => n.floor(),
            _ => {
                let last = self.get(o, a::LAST_INDEX)?;
                self.to_length(last)?
            }
        };
        let tracks = re.flags.global || re.flags.sticky;
        if !tracks {
            last = 0.0;
        }
        let caps = if last > s.len() as f64 { None } else { re.exec(s, last as usize, re.flags.sticky) };
        match &caps {
            Some(c) => {
                if tracks {
                    self.set(o, a::LAST_INDEX, Value::Num(c[1] as f64))?;
                }
                self.last_match = Some((s.clone(), c.clone()));
            }
            None if tracks => self.set(o, a::LAST_INDEX, Value::Num(0.0))?,
            None => {}
        }
        Ok(caps)
    }

    fn capture(&mut self, s: &Str, c: &[usize]) -> Value {
        if c[0] == NONE {
            return Value::Undefined;
        }
        self.new_slice(s, c[0], c[1])
    }
    /// The object with the text of named groups.
    fn named_groups(&mut self, re: &Regex, caps: &[usize], mut f: impl FnMut(&mut Vm, &[usize]) -> Value) -> Value {
        if re.names.is_empty() {
            return Value::Undefined;
        }
        let o = self.new_with(None, Kind::Ordinary);
        for (name, groups) in &re.names {
            let mut v = Value::Undefined;
            for &g in groups {
                let c = &caps[g as usize * 2..][..2];
                if c[0] != NONE {
                    v = f(self, c);
                }
            }
            let key = self.heap.key(name);
            self.put(o, key, v, WEC);
        }
        Value::Obj(o)
    }

    fn builtin_exec(&mut self, o: ObjId, input: StrId) -> Res {
        let s = self.heap.str(input);
        let Some(caps) = self.exec_raw(o, &s)? else { return Ok(Value::Null) };
        let Some(re) = self.regex(o) else { return Ok(Value::Null) };
        let items = caps.chunks(2).map(|c| self.capture(&s, c)).collect();
        let r = self.new_array(items);
        let groups = self.named_groups(&re, &caps, |vm, c| vm.capture(&s, c));
        let (realm, shape) = self.match_shape;
        if realm == self.realm {
            let r = &mut self.heap[r];
            r.shape = shape;
            r.slots.extend_from_slice(&[Value::Num(caps[0] as f64), Value::Str(input), groups]);
        } else {
            self.put_data(r, a::INDEX, caps[0] as f64);
            self.put_data(r, a::INPUT, Value::Str(input));
            self.put_data(r, a::GROUPS, groups);
            self.match_shape = (self.realm, self.heap[r].shape);
        }
        if re.flags.indices {
            let pair = |vm: &mut Vm, c: &[usize]| {
                if c[0] == NONE {
                    return Value::Undefined;
                }
                Value::Obj(vm.new_array(vec![Value::Num(c[0] as f64), Value::Num(c[1] as f64)]))
            };
            let items = caps.chunks(2).map(|c| pair(self, c)).collect();
            let d = self.new_array(items);
            let groups = self.named_groups(&re, &caps, pair);
            self.put_data(d, a::GROUPS, groups);
            self.put_data(r, a::INDICES, d);
        }
        Ok(Value::Obj(r))
    }

    /// RegExpExec (§22.2.7.1).
    fn regexp_exec(&mut self, r: Value, s: StrId) -> Res {
        let exec = self.get_v(r, a::EXEC)?;
        let own = matches!(exec, Value::Obj(f) if f == self.p(P::RegExpExec));
        if self.is_callable(exec) && !own {
            let v = self.call(exec, r, &[Value::Str(s)])?;
            if v.as_obj().is_none() && !matches!(v, Value::Null) {
                return Err(self.type_error("object null is not a function"));
            }
            return Ok(v);
        }
        let o = this_regexp(self, r, "exec")?;
        self.builtin_exec(o, s)
    }

    /// GetSubstitution (§22.1.3.19.1): expands `$1` and the like.
    pub(crate) fn substitute(
        &mut self,
        template: &Str,
        s: &Str,
        at: usize,
        matched: &Str,
        caps: &[Value],
        groups: Value,
        out: &mut StrBuf,
    ) -> Res<()> {
        let dollar = b'$' as u16;
        if !template.units().any(|u| u == dollar) {
            out.push_js(template);
            return Ok(());
        }
        let n = template.len();
        let digit = |i: usize| (i < n).then(|| template.at(i)).filter(|u| (48..58).contains(u)).map(|u| (u - 48) as usize);
        let mut i = 0;
        while i < n {
            let u = template.at(i);
            if u != dollar || i + 1 >= n {
                out.push(u);
                i += 1;
                continue;
            }
            match template.at(i + 1) as u8 as char {
                '$' => out.push(dollar),
                '&' => out.push_js(matched),
                '`' => out.push_js(&s.slice(0, at)),
                '\'' => out.push_js(&s.slice((at + matched.len()).min(s.len()), s.len())),
                '<' if !groups.is_undefined() => {
                    let Some(end) = template.find(&">".into(), i + 2) else {
                        out.push(u);
                        i += 1;
                        continue;
                    };
                    let name = self.new_str(template.slice(i + 2, end));
                    let k = self.to_key(name)?;
                    let v = self.get_v(groups, k)?;
                    if !v.is_undefined() {
                        let t = self.to_str(v)?;
                        out.push_js(&t);
                    }
                    i = end + 1;
                    continue;
                }
                _ => {
                    let two = digit(i + 1).zip(digit(i + 2)).map(|(x, y)| (x * 10 + y, 3));
                    let one = digit(i + 1).map(|x| (x, 2));
                    let Some((g, skip)) = two.filter(|g| g.0 >= 1 && g.0 <= caps.len()).or(one).filter(|g| g.0 >= 1 && g.0 <= caps.len())
                    else {
                        out.push(u);
                        i += 1;
                        continue;
                    };
                    if !caps[g - 1].is_undefined() {
                        let t = self.to_str(caps[g - 1])?;
                        out.push_js(&t);
                    }
                    i += skip;
                    continue;
                }
            }
            i += 2;
        }
        Ok(())
    }
}

fn this_regexp(vm: &mut Vm, this: Value, name: &str) -> Res<ObjId> {
    match this {
        Value::Obj(o) if matches!(vm.heap[o].kind, Kind::RegExp { .. }) => Ok(o),
        _ => vm.incompatible(&format!("RegExp.prototype.{name}"), this),
    }
}
fn this_object(vm: &mut Vm, this: Value, name: &str) -> Res<ObjId> {
    match this {
        Value::Obj(o) => Ok(o),
        _ => vm.incompatible(&format!("RegExp.prototype.{name}"), this),
    }
}

fn regexp(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (pattern, flags) = (arg(args, 0), arg(args, 1));
    let is_regexp = vm.is_regexp(pattern)?;
    let mut target = vm.new_target;
    if target.is_undefined() {
        target = Value::Obj(vm.callee);
        if is_regexp && flags.is_undefined() {
            let c = vm.get_v(pattern, a::CONSTRUCTOR)?;
            if vm.strict_eq(c, target) {
                return Ok(pattern);
            }
        }
    }
    let (mut p, mut f) = (pattern, flags);
    if let Value::Obj(o) = pattern {
        if let Kind::RegExp { source, flags: old, .. } = vm.heap[o].kind {
            p = Value::Str(source);
            if flags.is_undefined() {
                f = Value::Str(old);
            }
        } else if is_regexp {
            p = vm.get(o, a::SOURCE)?;
            if flags.is_undefined() {
                f = vm.get(o, a::FLAGS)?;
            }
        }
    }
    let proto = vm.proto_from(target, P::RegExp)?;
    vm.alloc_regexp(proto, p, f)
}

/// AdvanceStringIndex.
fn advance(s: &Str, i: f64, unicode: bool) -> f64 {
    if unicode && i < s.len() as f64 {
        return i + s.code_point(i as usize).1 as f64;
    }
    i + 1.0
}

/// The flags as the program sees them: global and full Unicode.
fn read_flags(vm: &mut Vm, o: ObjId) -> Res<(bool, bool, Str)> {
    let f = vm.get(o, a::FLAGS)?;
    let f = vm.to_str(f)?;
    let has = |c: u8| f.units().any(|u| u == c as u16);
    Ok((has(b'g'), has(b'u') || has(b'v'), f.clone()))
}

/// After an empty match, moves on by one character.
fn step_empty(vm: &mut Vm, o: ObjId, s: &Str, unicode: bool) -> Res<()> {
    let i = vm.get(o, a::LAST_INDEX)?;
    let i = vm.to_length(i)?;
    vm.set(o, a::LAST_INDEX, Value::Num(advance(s, i, unicode)))
}

fn symbol_match(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = this_object(vm, this, "[Symbol.match]")?;
    let input = vm.to_string(arg(args, 0))?;
    let (global, unicode, _) = read_flags(vm, o)?;
    if !global {
        return vm.regexp_exec(this, input);
    }
    let s = vm.heap.str(input);
    vm.set(o, a::LAST_INDEX, Value::Num(0.0))?;
    let mut out = Vec::new();
    if let (true, Some(re)) = (vm.is_plain_regexp(o), vm.regex(o)) {
        let (mut at, mut last) = (0, None);
        while at <= s.len() {
            let Some(c) = re.exec(&s, at, re.flags.sticky) else { break };
            at = if c[1] == c[0] { advance(&s, c[1] as f64, unicode) as usize } else { c[1] };
            out.push(vm.capture(&s, &c));
            last = Some(c);
        }
        if let Some(c) = last {
            vm.last_match = Some((s, c));
        }
        return Ok(if out.is_empty() { Value::Null } else { Value::Obj(vm.new_array(out)) });
    }
    loop {
        let m = match vm.regexp_exec(this, input)? {
            Value::Obj(r) => {
                let m = vm.get(r, PropKey::Index(0))?;
                Value::Str(vm.to_string(m)?)
            }
            _ => break,
        };
        if vm.text(m).is_empty() {
            step_empty(vm, o, &s, unicode)?;
        }
        out.push(m);
    }
    if out.is_empty() {
        return Ok(Value::Null);
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn match_all(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = this_object(vm, this, "[Symbol.matchAll]")?;
    let s = vm.to_string(arg(args, 0))?;
    let default = vm.p(P::RegExpCtor);
    let c = vm.species_constructor(o, default)?;
    let (global, unicode, flags) = read_flags(vm, o)?;
    let flags = vm.new_str(flags);
    let r = vm.construct(c, &[this, flags], c)?;
    let last = vm.get(o, a::LAST_INDEX)?;
    let last = vm.to_length(last)?;
    vm.set(r, a::LAST_INDEX, Value::Num(last))?;
    Ok(Value::Obj(vm.new_kind(P::RegExpStringIterator, Kind::RegExpIter { regex: r, s, global, unicode, done: false })))
}

fn iterator_next(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let it = match this {
        Value::Obj(o) => match vm.heap[o].kind {
            Kind::RegExpIter { regex, s, global, unicode, done } => Some((o, regex, s, global, unicode, done)),
            _ => None,
        },
        _ => None,
    };
    let Some((it, r, s, global, unicode, done)) = it else {
        return vm.incompatible("RegExp String Iterator.prototype.next", this);
    };
    if done {
        return Ok(vm.iter_result(Value::Undefined, true));
    }
    let m = vm.regexp_exec(Value::Obj(r), s)?;
    let Value::Obj(x) = m else {
        if let Kind::RegExpIter { done, .. } = &mut vm.heap[it].kind {
            *done = true;
        }
        return Ok(vm.iter_result(Value::Undefined, true));
    };
    if global {
        let t = vm.get(x, PropKey::Index(0))?;
        if vm.to_str(t)?.is_empty() {
            let s = vm.heap.str(s);
            step_empty(vm, r, &s, unicode)?;
        }
    } else if let Kind::RegExpIter { done, .. } = &mut vm.heap[it].kind {
        *done = true;
    }
    Ok(vm.iter_result(m, false))
}

fn replace(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = this_object(vm, this, "[Symbol.replace]")?;
    let input = vm.to_string(arg(args, 0))?;
    let s = vm.heap.str(input);
    let mut with = arg(args, 1);
    let function = vm.is_callable(with);
    if !function {
        with = Value::Str(vm.to_string(with)?);
    }
    let template = vm.text(with);
    if vm.is_plain_regexp(o) {
        return replace_plain(vm, o, input, &s, with, function, &template);
    }
    let (global, unicode, _) = read_flags(vm, o)?;
    if global {
        vm.set(o, a::LAST_INDEX, Value::Num(0.0))?;
    }
    let mut results = Vec::new();
    while let Value::Obj(r) = vm.regexp_exec(this, input)? {
        results.push(r);
        if !global {
            break;
        }
        let m = vm.get(r, PropKey::Index(0))?;
        if vm.to_str(m)?.is_empty() {
            step_empty(vm, o, &s, unicode)?;
        }
    }
    let mut out = StrBuf::new();
    let mut end = 0;
    for r in results {
        let n = vm.length_of(r)?.max(1.0) - 1.0;
        let m = vm.get(r, PropKey::Index(0))?;
        let m = vm.to_string(m)?;
        let matched = vm.heap.str(m);
        let at = vm.get(r, a::INDEX)?;
        let at = vm.to_integer(at)?.clamp(0.0, s.len() as f64) as usize;
        let mut caps = Vec::new();
        for i in 1..=n as u32 {
            let c = vm.get(r, PropKey::Index(i))?;
            caps.push(if c.is_undefined() { c } else { Value::Str(vm.to_string(c)?) });
        }
        let groups = vm.get(r, a::GROUPS)?;
        let mut piece = StrBuf::new();
        if function {
            let mut list = vec![Value::Str(m)];
            list.extend(&caps);
            list.extend([Value::Num(at as f64), Value::Str(input)]);
            if !groups.is_undefined() {
                list.push(groups);
            }
            let v = vm.call(with, Value::Undefined, &list)?;
            let v = vm.to_str(v)?;
            piece.push_js(&v);
        } else {
            let groups = if groups.is_undefined() { groups } else { Value::Obj(vm.to_object(groups)?) };
            vm.substitute(&template, &s, at, &matched, &caps, groups, &mut piece)?;
        }
        if at >= end {
            out.push_js(&s.slice(end, at));
            out.push_js(&piece.finish());
            end = at + matched.len();
        }
    }
    if end < s.len() {
        out.push_js(&s.slice(end, s.len()));
    }
    Ok(vm.new_str(out.finish()))
}

/// The same without creating a result object for every match.
fn replace_plain(vm: &mut Vm, o: ObjId, input: StrId, s: &Str, with: Value, function: bool, template: &Str) -> Res {
    let Some(re) = vm.regex(o) else { return Ok(Value::Undefined) };
    let unicode = re.flags.unicode || re.flags.unicode_sets;
    let mut found = Vec::new();
    if re.flags.global {
        let mut at = 0;
        while at <= s.len() {
            let Some(c) = re.exec(s, at, re.flags.sticky) else { break };
            at = if c[1] == c[0] { advance(s, c[1] as f64, unicode) as usize } else { c[1] };
            found.push(c);
        }
        vm.set(o, a::LAST_INDEX, Value::Num(0.0))?;
    } else if let Some(c) = vm.exec_raw(o, s)? {
        found.push(c);
    }
    let Some(last) = found.last() else { return Ok(Value::Str(input)) };
    vm.last_match = Some((s.clone(), last.clone()));
    let simple = !function && !template.units().any(|u| u == b'$' as u16);
    let mut out = StrBuf::new();
    let mut end = 0;
    for c in found {
        out.push_slice(s, end, c[0]);
        end = c[1];
        if simple {
            out.push_js(template);
            continue;
        }
        let mark = vm.mark();
        let mut list: Vec<Value> = c.chunks(2).map(|c| vm.capture(s, c)).collect();
        let groups = vm.named_groups(&re, &c, |vm, c| vm.capture(s, c));
        if function {
            list.extend([Value::Num(c[0] as f64), Value::Str(input)]);
            if !groups.is_undefined() {
                list.push(groups);
            }
            let v = vm.call(with, Value::Undefined, &list)?;
            let v = vm.to_str(v)?;
            out.push_js(&v);
        } else {
            vm.substitute(template, s, c[0], &s.slice(c[0], c[1]), &list[1..], groups, &mut out)?;
        }
        vm.release(mark);
        if out.len() > MAX_STRING {
            return Err(vm.range_error("Invalid string length"));
        }
    }
    out.push_slice(s, end, s.len());
    Ok(vm.new_str(out.finish()))
}

fn search(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = this_object(vm, this, "[Symbol.search]")?;
    let s = vm.to_string(arg(args, 0))?;
    let before = vm.get(o, a::LAST_INDEX)?;
    if !vm.same_value(before, Value::Num(0.0)) {
        vm.set(o, a::LAST_INDEX, Value::Num(0.0))?;
    }
    let r = vm.regexp_exec(this, s)?;
    let after = vm.get(o, a::LAST_INDEX)?;
    if !vm.same_value(before, after) {
        vm.set(o, a::LAST_INDEX, before)?;
    }
    match r {
        Value::Obj(r) => vm.get(r, a::INDEX),
        _ => Ok(Value::Num(-1.0)),
    }
}

fn split(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = this_object(vm, this, "[Symbol.split]")?;
    let input = vm.to_string(arg(args, 0))?;
    let s = vm.heap.str(input);
    let default = vm.p(P::RegExpCtor);
    let plain = vm.is_plain_regexp(o);
    let c = vm.species_constructor(o, default)?;
    let limit = |vm: &mut Vm| match arg(args, 1) {
        Value::Undefined => Ok(u32::MAX as usize),
        v => vm.to_uint32(v).map(|n| n as usize),
    };
    let mut out = Vec::new();
    if let (true, true, Some(re)) = (plain, c == default, vm.regex(o)) {
        let limit = limit(vm)?;
        if limit == 0 {
            return Ok(Value::Obj(vm.new_array(out)));
        }
        let unicode = re.flags.unicode || re.flags.unicode_sets;
        if s.is_empty() {
            if re.exec(&s, 0, true).is_none() {
                out.push(Value::Str(input));
            }
            return Ok(Value::Obj(vm.new_array(out)));
        }
        let (mut p, mut q) = (0, 0);
        while q < s.len() {
            let Some(c) = re.exec(&s, q, false).filter(|c| c[0] < s.len()) else { break };
            if c[1] == p {
                q = advance(&s, c[0].max(q) as f64, unicode) as usize;
                continue;
            }
            out.push(vm.new_slice(&s, p, c[0]));
            if out.len() >= limit {
                return Ok(Value::Obj(vm.new_array(out)));
            }
            for g in c[2..].chunks(2) {
                out.push(vm.capture(&s, g));
                if out.len() >= limit {
                    return Ok(Value::Obj(vm.new_array(out)));
                }
            }
            (p, q) = (c[1], c[1]);
        }
        out.push(vm.new_slice(&s, p, s.len()));
        return Ok(Value::Obj(vm.new_array(out)));
    }
    let (_, unicode, flags) = read_flags(vm, o)?;
    let flags = if flags.units().any(|u| u == b'y' as u16) { flags.to_string() } else { format!("{flags}y") };
    let flags = vm.new_str(flags);
    let r = vm.construct(c, &[this, flags], c)?;
    let limit = limit(vm)?;
    if limit == 0 {
        return Ok(Value::Obj(vm.new_array(out)));
    }
    if s.is_empty() {
        if let Value::Null = vm.regexp_exec(Value::Obj(r), input)? {
            out.push(Value::Str(input));
        }
        return Ok(Value::Obj(vm.new_array(out)));
    }
    let (mut p, mut q) = (0, 0);
    while q < s.len() {
        vm.set(r, a::LAST_INDEX, Value::Num(q as f64))?;
        let m = vm.regexp_exec(Value::Obj(r), input)?;
        let e = vm.get(r, a::LAST_INDEX)?;
        let e = vm.to_length(e)?.min(s.len() as f64) as usize;
        let Value::Obj(m) = m else {
            q = advance(&s, q as f64, unicode) as usize;
            continue;
        };
        if e == p {
            q = advance(&s, q as f64, unicode) as usize;
            continue;
        }
        out.push(vm.new_slice(&s, p, q));
        if out.len() >= limit {
            return Ok(Value::Obj(vm.new_array(out)));
        }
        p = e;
        let n = vm.length_of(m)?;
        for i in 1..n as u32 {
            out.push(vm.get(m, PropKey::Index(i))?);
            if out.len() >= limit {
                return Ok(Value::Obj(vm.new_array(out)));
            }
        }
        q = p;
    }
    out.push(vm.new_slice(&s, p, s.len()));
    Ok(Value::Obj(vm.new_array(out)))
}
