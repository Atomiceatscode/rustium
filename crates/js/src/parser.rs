//! Syntactic grammar (ECMA-262 §13–16).
//!
//! Patterns and arrow parameters are first read as expressions, then converted
//! once `=` or `=>` shows what they are.

use crate::ast::*;
use crate::atoms::{self as a, Atom, Atoms};
use crate::lexer::{describe, LexResult, Lexer, SyntaxError, Tok, Token, P};
use crate::scope::{known_body, Known};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

type R<T> = LexResult<T>;

/// What the code surrounding a function body or `eval` call permits.
#[derive(Clone, Copy, Default, Debug)]
pub struct Context {
    pub strict: bool,
    pub in_func: bool,
    pub is_async: bool,
    pub is_generator: bool,
    pub new_target: bool,
    pub super_prop: bool,
    pub super_call: bool,
    /// In a class field initialiser, where `arguments` is not allowed.
    pub no_arguments: bool,
    /// In a class static block, where `await` is reserved.
    pub no_await: bool,
}

#[derive(Default)]
struct Labels {
    names: Vec<(Atom, bool)>,
    loops: u32,
    switches: u32,
}

struct Privates {
    declared: Vec<(Atom, u8)>,
    used: Vec<(Atom, u32)>,
}

pub struct Parser<'a> {
    lexer: Lexer,
    atoms: &'a mut Atoms,
    tok: Token,
    peeked: Option<Token>,
    prev_end: u32,
    cx: Context,
    module: bool,
    labels: Labels,
    /// `in` is not an operator in the head of a `for` loop.
    no_in: bool,
    /// Where an arrow function may start.
    arrow_at: u32,
    /// The first thing that is only valid in a pattern.
    cover: Option<(u32, &'static str)>,
    privates: Vec<Privates>,
    /// Private names of the classes around an `eval` call.
    outer_privates: Vec<Atom>,
    /// The code has been parsed before without errors.
    known: bool,
    /// What is known about functions in it, which need no second look.
    bodies: &'a [Known],
    /// Where this function's last `yield` or `await` expression is, and the
    /// last use of `await` as a name.
    suspends: Option<u32>,
    await_name: Option<u32>,
    /// In parameters, where neither expression is allowed.
    in_params: bool,
    /// At the top level of a script or directly in a `case`, where `using` is
    /// not allowed.
    no_using: bool,
    depth: u32,
}

const MAX_DEPTH: u32 = 1200;
const BAD_SHORTHAND: &str = "Invalid shorthand property initializer";
const BAD_TARGET: &str = "Invalid left-hand side in assignment";
const BAD_PATTERN: &str = "Invalid destructuring assignment target";

fn binary_op(t: &Tok) -> Option<(u8, Result<BinOp, LogicalOp>)> {
    use BinOp::*;
    let Tok::Punct(p) = t else {
        return match t {
            Tok::Ident(a::IN) => Some((8, Ok(In))),
            Tok::Ident(a::INSTANCEOF) => Some((8, Ok(InstanceOf))),
            _ => None,
        };
    };
    Some(match p {
        P::Nullish => (1, Err(LogicalOp::Nullish)),
        P::OrOr => (2, Err(LogicalOp::Or)),
        P::AndAnd => (3, Err(LogicalOp::And)),
        P::Or => (4, Ok(Or)),
        P::Xor => (5, Ok(Xor)),
        P::And => (6, Ok(And)),
        P::Eq => (7, Ok(Eq)),
        P::Ne => (7, Ok(Ne)),
        P::StrictEq => (7, Ok(StrictEq)),
        P::StrictNe => (7, Ok(StrictNe)),
        P::Lt => (8, Ok(Lt)),
        P::Gt => (8, Ok(Gt)),
        P::Le => (8, Ok(Le)),
        P::Ge => (8, Ok(Ge)),
        P::Shl => (9, Ok(Shl)),
        P::Shr => (9, Ok(Shr)),
        P::UShr => (9, Ok(UShr)),
        P::Add => (10, Ok(Add)),
        P::Sub => (10, Ok(Sub)),
        P::Mul => (11, Ok(Mul)),
        P::Div => (11, Ok(Div)),
        P::Mod => (11, Ok(Mod)),
        P::Exp => (12, Ok(Exp)),
        _ => return None,
    })
}

fn assign_op(p: P) -> Option<AssignOp> {
    use AssignOp::*;
    Some(match p {
        P::Assign => Plain,
        P::AddAssign => Bin(BinOp::Add),
        P::SubAssign => Bin(BinOp::Sub),
        P::MulAssign => Bin(BinOp::Mul),
        P::DivAssign => Bin(BinOp::Div),
        P::ModAssign => Bin(BinOp::Mod),
        P::ExpAssign => Bin(BinOp::Exp),
        P::ShlAssign => Bin(BinOp::Shl),
        P::ShrAssign => Bin(BinOp::Shr),
        P::UShrAssign => Bin(BinOp::UShr),
        P::AndAssign => Bin(BinOp::And),
        P::OrAssign => Bin(BinOp::Or),
        P::XorAssign => Bin(BinOp::Xor),
        P::AndAndAssign => Logical(LogicalOp::And),
        P::OrOrAssign => Logical(LogicalOp::Or),
        P::NullishAssign => Logical(LogicalOp::Nullish),
        _ => return None,
    })
}

/// The state of the parser around a function.
struct Saved {
    cx: Context,
    labels: Labels,
    no_in: bool,
    in_params: bool,
    suspends: Option<u32>,
    await_name: Option<u32>,
    no_using: bool,
}

struct FuncHead {
    name: Option<Atom>,
    kind: FuncKind,
    is_async: bool,
    is_generator: bool,
    self_name: bool,
    start: u32,
}

/// Parses a script, module or `eval` code into a parameterless function.
pub fn parse_program(src: Rc<str>, atoms: &mut Atoms, cx: Context, module: bool, privates: Vec<Atom>) -> R<Func> {
    let mut p = Parser::new(src, atoms, cx, module)?;
    p.outer_privates = privates;
    p.cx.strict |= module;
    p.cx.is_async |= module;
    let (body, strict) = p.body(&[], false)?;
    if p.tok.t != Tok::Eof {
        return p.unexpected();
    }
    Ok(Func {
        name: None,
        params: Vec::new(),
        rest: None,
        body: RefCell::new(body),
        body_at: 0,
        dropped: Cell::new(false),
        eager: true,
            trimmed: Cell::new(false),
        kind: FuncKind::Normal,
        is_async: module,
        is_generator: false,
        strict,
        self_name: false,
        start: 0,
        end: p.tok.end,
        scope: Cell::new(NO_SCOPE),
        body_scope: Cell::new(NO_SCOPE),
        code: OnceCell::new(),
    })
}

/// Parses the body of a function again after `drop_body`.
/// The bodies of functions in it are left out where they are known.
pub fn parse_body<'a>(src: Rc<str>, atoms: &'a mut Atoms, f: &Func, module: bool, bodies: &'a [Known]) -> R<Vec<Stmt>> {
    let cx = Context {
        strict: f.strict,
        in_func: true,
        is_async: f.is_async,
        is_generator: f.is_generator,
        new_target: true,
        super_prop: true,
        super_call: true,
        no_arguments: false,
        no_await: false,
    };
    let mut p = Parser::at(src, atoms, cx, module, f.body_at as usize)?;
    p.known = true;
    p.bodies = bodies;
    p.no_using = false;
    Ok(p.body(&[], false)?.0)
}

/// Parses the source that the `Function` constructor puts together.
pub fn parse_function(src: Rc<str>, atoms: &mut Atoms) -> R<Rc<Func>> {
    let mut p = Parser::new(src, atoms, Context::default(), false)?;
    let e = p.expression()?;
    if p.tok.t != Tok::Eof {
        return p.unexpected();
    }
    match e {
        Expr::Func(f) => Ok(f),
        Expr::Paren(e) => match *e {
            Expr::Func(f) => Ok(f),
            _ => p.unexpected(),
        },
        _ => p.unexpected(),
    }
}

impl<'a> Parser<'a> {
    fn new(src: Rc<str>, atoms: &'a mut Atoms, cx: Context, module: bool) -> R<Parser<'a>> {
        Parser::at(src, atoms, cx, module, 0)
    }
    fn at(src: Rc<str>, atoms: &'a mut Atoms, cx: Context, module: bool, pos: usize) -> R<Parser<'a>> {
        let mut lexer = Lexer::new(src);
        if pos > 0 {
            lexer.pos = pos;
        }
        lexer.html_comments = !module;
        let tok = lexer.next(atoms)?;
        Ok(Parser {
            lexer,
            atoms,
            tok,
            peeked: None,
            prev_end: 0,
            cx,
            module,
            labels: Labels::default(),
            no_in: false,
            arrow_at: u32::MAX,
            cover: None,
            privates: Vec::new(),
            outer_privates: Vec::new(),
            known: false,
            bodies: &[],
            suspends: None,
            await_name: None,
            in_params: false,
            no_using: !module,
            depth: 0,
        })
    }

    // ---- tokens -------------------------------------------------------

    fn advance(&mut self) -> R<Token> {
        let next = match self.peeked.take() {
            Some(t) => t,
            None => self.lexer.next(self.atoms)?,
        };
        self.prev_end = self.tok.end;
        Ok(std::mem::replace(&mut self.tok, next))
    }

    fn peek(&mut self) -> R<&Token> {
        if self.peeked.is_none() {
            self.peeked = Some(self.lexer.next(self.atoms)?);
        }
        Ok(self.peeked.as_ref().unwrap_or(&self.tok))
    }

    fn error<T>(&self, message: impl Into<String>, pos: u32) -> R<T> {
        Err(SyntaxError { message: message.into(), pos })
    }

    fn unexpected<T>(&self) -> R<T> {
        self.error(describe(&self.tok, self.atoms, &self.lexer.src), self.tok.start)
    }

    fn is(&self, p: P) -> bool {
        self.tok.t == Tok::Punct(p)
    }
    /// A keyword, which cannot contain escapes.
    fn is_word(&self, w: Atom) -> bool {
        self.tok.t == Tok::Ident(w) && !self.tok.odd
    }
    fn eat(&mut self, p: P) -> R<bool> {
        if self.is(p) {
            self.advance()?;
            return Ok(true);
        }
        Ok(false)
    }
    fn eat_word(&mut self, w: Atom) -> R<bool> {
        if self.is_word(w) {
            self.advance()?;
            return Ok(true);
        }
        Ok(false)
    }
    fn expect(&mut self, p: P) -> R<()> {
        if !self.eat(p)? {
            return self.unexpected();
        }
        Ok(())
    }
    fn expect_word(&mut self, w: Atom) -> R<()> {
        if !self.eat_word(w)? {
            return self.unexpected();
        }
        Ok(())
    }

    fn semicolon(&mut self) -> R<()> {
        if self.eat(P::Semi)? || self.is(P::RBrace) || self.tok.nl || self.tok.t == Tok::Eof {
            return Ok(());
        }
        self.unexpected()
    }

    fn deeper(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("Maximum call stack size exceeded", self.tok.start);
        }
        Ok(())
    }

    // ---- identifiers --------------------------------------------------

    /// Checks that a word can be used as an identifier here.
    fn check_ident(&self, w: Atom, pos: u32) -> R<()> {
        let bad = w.is_reserved()
            || (self.cx.strict && w.is_strict_reserved())
            || (w == a::YIELD && self.cx.is_generator)
            || (w == a::AWAIT && (self.cx.is_async || self.module || self.cx.no_await))
            || (w == a::ARGUMENTS && self.cx.no_arguments);
        if bad {
            let what = if w.is_strict_reserved() { "strict mode reserved word".into() } else { format!("token '{}'", self.atoms.get(w)) };
            return self.error(format!("Unexpected {what}"), pos);
        }
        Ok(())
    }

    fn check_binding(&self, w: Atom, pos: u32) -> R<()> {
        self.check_ident(w, pos)?;
        if self.cx.strict && (w == a::EVAL || w == a::ARGUMENTS) {
            return self.error("Unexpected eval or arguments in strict mode", pos);
        }
        Ok(())
    }

    fn binding_ident(&mut self) -> R<(Atom, u32)> {
        let Tok::Ident(w) = self.tok.t else { return self.unexpected() };
        let pos = self.tok.start;
        self.check_binding(w, pos)?;
        self.advance()?;
        Ok((w, pos))
    }

    fn is_ident(&self) -> bool {
        matches!(self.tok.t, Tok::Ident(w) if self.check_ident(w, 0).is_ok())
    }

    // ---- functions ----------------------------------------------------

    /// Statements up to the closing brace, or to the end of a program.
    /// Returns whether the code is strict.
    fn body(&mut self, params: &[Elem], rest: bool) -> R<(Vec<Stmt>, bool)> {
        let mut out = Vec::new();
        let mut prologue = true;
        let mut octal = None;
        while !self.is(P::RBrace) && self.tok.t != Tok::Eof {
            if prologue {
                if let Tok::Str(s) = self.tok.t {
                    let t = self.tok.clone();
                    if t.odd {
                        octal = Some(t.start);
                    }
                    let raw = &self.lexer.src[t.start as usize + 1..t.end as usize - 1];
                    let is_directive = raw == "use strict" && s == a::USE_STRICT;
                    let stmt = self.statement()?;
                    // The string must be the whole statement.
                    if is_directive && matches!(stmt, Stmt::Expr(Expr::Str(_))) {
                        if rest || params.iter().any(|e| e.init.is_some() || !matches!(e.pat, Pat::Ident(..))) {
                            let m = "Illegal 'use strict' directive in function with non-simple parameter list";
                            return self.error(m, t.start);
                        }
                        // The next token was read before strict mode applied.
                        if !self.cx.strict && self.tok.odd && matches!(self.tok.t, Tok::Num(_) | Tok::Str(_)) {
                            octal = Some(self.tok.start);
                        }
                        self.cx.strict = true;
                    }
                    prologue = matches!(stmt, Stmt::Expr(Expr::Str(_)));
                    out.push(stmt);
                    if let (true, Some(pos)) = (self.cx.strict, octal) {
                        return self.error("Octal escape sequences are not allowed in strict mode.", pos);
                    }
                    continue;
                }
                prologue = false;
            }
            out.push(self.statement_item()?);
        }
        out.shrink_to_fit();
        Ok((out, self.cx.strict))
    }

    /// Parses parameters and body, from `(` to `}`.
    fn function(&mut self, h: FuncHead) -> R<Rc<Func>> {
        self.deeper()?;
        let saved = self.enter(&h);
        let start = self.tok.start;
        self.expect(P::LParen)?;
        let mut params = Vec::new();
        let mut rest = None;
        self.in_params = true;
        while !self.is(P::RParen) {
            if self.eat(P::Ellipsis)? {
                rest = Some(self.binding_pattern()?);
                break;
            }
            params.push(self.binding_elem()?);
            if !self.eat(P::Comma)? {
                break;
            }
        }
        self.in_params = false;
        self.expect(P::RParen)?;
        let count = params.len() + rest.is_some() as usize;
        match h.kind {
            FuncKind::Getter if count != 0 => return self.error("Getter must not have any formal parameters.", start),
            FuncKind::Setter if params.len() != 1 || rest.is_some() => {
                return self.error("Setter must have exactly one formal parameter.", start)
            }
            _ => {}
        }
        self.expect(P::LBrace)?;
        self.finish_function(h, params, rest, saved, true)
    }

    fn enter(&mut self, h: &FuncHead) -> Saved {
        let cx = self.cx;
        let arrow = h.kind == FuncKind::Arrow;
        self.cx = Context {
            strict: cx.strict,
            in_func: true,
            is_async: h.is_async,
            is_generator: h.is_generator,
            new_target: cx.new_target || !arrow,
            super_prop: if arrow { cx.super_prop } else { h.kind != FuncKind::Normal },
            super_call: if arrow { cx.super_call } else { h.kind == FuncKind::DerivedConstructor },
            no_arguments: arrow && cx.no_arguments,
            no_await: arrow && cx.no_await,
        };
        Saved {
            cx,
            labels: std::mem::take(&mut self.labels),
            no_in: std::mem::replace(&mut self.no_in, false),
            in_params: std::mem::replace(&mut self.in_params, false),
            suspends: self.suspends,
            await_name: self.await_name,
            no_using: std::mem::replace(&mut self.no_using, false),
        }
    }

    /// Parses the body and restores the outer context.
    fn finish_function(
        &mut self,
        h: FuncHead,
        params: Vec<Elem>,
        rest: Option<Pat>,
        saved: Saved,
        braces: bool,
    ) -> R<Rc<Func>> {
        let outer_strict = self.cx.strict;
        // Arrow functions in static blocks may use `await` as a name.
        self.cx.no_await &= h.kind != FuncKind::Arrow;
        let mut body = Vec::new();
        let after = self.prev_end;
        let body_at = if braces && self.lexer.src[..after as usize].ends_with('{') { after } else { 0 };
        let eager = self.lexer.src[..h.start as usize].ends_with(['(', '!']);
        let known = if eager || body_at == 0 { None } else { known_body(self.bodies, body_at) };
        if let Some(k) = known {
            // Goes on at the closing brace.
            self.peeked = None;
            self.lexer.pos = k.end as usize - 1;
            self.tok = self.lexer.next(self.atoms)?;
            self.cx.strict = k.strict;
        } else if braces {
            body = self.body(&params, rest.is_some())?.0;
        } else {
            self.no_in = saved.no_in;
            body = vec![Stmt::Return(Some(self.assign()?))];
        }
        let strict = self.cx.strict;
        // A strict body makes the name and parameters strict as well.
        if strict && !outer_strict {
            if let Some(n) = h.name.filter(|_| h.kind == FuncKind::Normal) {
                self.check_binding(n, h.start)?;
            }
            for p in &params {
                self.check_binding_pattern(&p.pat, h.start)?;
            }
        }
        let simple = rest.is_none() && params.iter().all(|p| p.init.is_none() && matches!(p.pat, Pat::Ident(..)));
        if strict || !simple || !matches!(h.kind, FuncKind::Normal) {
            let mut names = Vec::new();
            params.iter().for_each(|p| pattern_names(&p.pat, &mut names));
            rest.iter().for_each(|p| pattern_names(p, &mut names));
            let mut seen = std::collections::HashSet::new();
            if names.iter().any(|(n, _)| !seen.insert(*n)) {
                return self.error("Duplicate parameter name not allowed in this context", h.start);
            }
        }
        (self.cx, self.labels, self.no_in, self.in_params) = (saved.cx, saved.labels, saved.no_in, saved.in_params);
        self.no_using = saved.no_using;
        self.suspends = saved.suspends;
        if braces {
            self.await_name = saved.await_name;
        }
        if braces {
            // The token after the brace belongs to the outer context.
            self.expect(P::RBrace)?;
        }
        self.depth = self.depth.saturating_sub(1);
        Ok(Rc::new(Func {
            name: h.name,
            params,
            rest,
            body: RefCell::new(body),
            body_at,
            dropped: Cell::new(known.is_some()),
            eager,
            trimmed: Cell::new(false),
            kind: h.kind,
            is_async: h.is_async,
            is_generator: h.is_generator,
            strict,
            self_name: h.self_name,
            start: h.start,
            end: self.prev_end,
            scope: Cell::new(NO_SCOPE),
            body_scope: Cell::new(NO_SCOPE),
            code: OnceCell::new(),
        }))
    }

    /// Checks names again after a pattern's context became strict or async.
    fn check_binding_pattern(&self, p: &Pat, pos: u32) -> R<()> {
        let mut names = Vec::new();
        pattern_names(p, &mut names);
        for (n, at) in names {
            self.check_binding(n, if at == 0 { pos } else { at })?;
        }
        Ok(())
    }

    /// After `function`, with `async` handled by the caller.
    fn function_after_keyword(&mut self, start: u32, is_async: bool, declaration: bool) -> R<Rc<Func>> {
        let is_generator = self.eat(P::Mul)?;
        let mut name = None;
        if let Tok::Ident(w) = self.tok.t {
            let pos = self.tok.start;
            let outer = self.cx;
            if !declaration {
                // An expression's name is bound inside the function.
                (self.cx.is_async, self.cx.is_generator) = (is_async, is_generator);
                self.cx.no_arguments = false;
                self.cx.no_await = false;
            }
            self.check_binding(w, pos)?;
            self.cx = outer;
            self.advance()?;
            name = Some(w);
        } else if declaration {
            return self.unexpected();
        }
        let self_name = !declaration && name.is_some();
        self.function(FuncHead { name, kind: FuncKind::Normal, is_async, is_generator, self_name, start })
    }

    fn arrow(&mut self, params: Vec<Expr>, rest: Option<Pat>, start: u32, is_async: bool) -> R<Expr> {
        // Parameters were parsed in the outer context; now they are bindings.
        let h = FuncHead { name: None, kind: FuncKind::Arrow, is_async, is_generator: false, self_name: false, start };
        if self.tok.nl {
            return self.unexpected();
        }
        self.expect(P::Arrow)?;
        self.deeper()?;
        let after = |p: Option<u32>| p.filter(|&p| p >= start);
        if let Some(pos) = after(self.suspends).or(after(self.await_name).filter(|_| is_async)) {
            return self.error("Yield or await expression not allowed in formal parameter", pos);
        }
        let saved = self.enter(&h);
        let mut list = Vec::new();
        for e in params {
            let elem = self.to_elem(e, true)?;
            list.push(elem);
        }
        for e in &list {
            self.check_binding_pattern(&e.pat, start)?;
        }
        if let Some(r) = &rest {
            self.check_binding_pattern(r, start)?;
        }
        let braces = self.is(P::LBrace);
        if braces {
            self.advance()?;
        }
        Ok(Expr::Func(self.finish_function(h, list, rest, saved, braces)?))
    }

    // ---- patterns -----------------------------------------------------

    fn binding_pattern(&mut self) -> R<Pat> {
        if self.eat(P::LBracket)? {
            let mut items = Vec::new();
            let mut rest = None;
            while !self.is(P::RBracket) {
                if self.eat(P::Comma)? {
                    items.push(None);
                    continue;
                }
                if self.eat(P::Ellipsis)? {
                    rest = Some(Box::new(self.binding_pattern()?));
                    break;
                }
                items.push(Some(self.binding_elem()?));
                if !self.eat(P::Comma)? {
                    break;
                }
            }
            self.expect(P::RBracket)?;
            return Ok(Pat::Array(items, rest));
        }
        if self.eat(P::LBrace)? {
            let mut props = Vec::new();
            let mut rest = None;
            while !self.is(P::RBrace) {
                if self.eat(P::Ellipsis)? {
                    let (n, pos) = self.binding_ident()?;
                    rest = Some(Box::new(Pat::Ident(n, pos)));
                    break;
                }
                let t = self.tok.clone();
                let key = self.prop_name(false)?;
                let elem = if self.eat(P::Colon)? {
                    self.binding_elem()?
                } else {
                    let Tok::Ident(w) = t.t else { return self.unexpected() };
                    self.check_binding(w, t.start)?;
                    let init = if self.eat(P::Assign)? { Some(self.assign_in()?) } else { None };
                    Elem { pat: Pat::Ident(w, t.start), init }
                };
                props.push((key, elem));
                if !self.eat(P::Comma)? {
                    break;
                }
            }
            self.expect(P::RBrace)?;
            return Ok(Pat::Object(props, rest));
        }
        let (n, pos) = self.binding_ident()?;
        Ok(Pat::Ident(n, pos))
    }

    fn binding_elem(&mut self) -> R<Elem> {
        let pat = self.binding_pattern()?;
        let init = if self.eat(P::Assign)? { Some(self.assign_in()?) } else { None };
        Ok(Elem { pat, init })
    }

    /// Reads an expression as a pattern: of bindings, or of targets.
    fn to_pat(&self, e: Expr, binding: bool, pos: u32) -> R<Pat> {
        Ok(match e {
            Expr::Ident(n, at) => {
                self.check_binding(n, at)?;
                Pat::Ident(n, at)
            }
            Expr::Array(items) => {
                let mut out = Vec::new();
                let mut rest = None;
                let n = items.len();
                for (i, item) in items.into_iter().enumerate() {
                    if rest.is_some() {
                        return self.error("Rest element must be last element", pos);
                    }
                    match item {
                        None => out.push(None),
                        Some(Expr::Spread(inner)) => {
                            if i + 1 != n || matches!(*inner, Expr::Assign(..)) {
                                return self.error("Rest element must be last element", pos);
                            }
                            rest = Some(Box::new(self.to_pat(*inner, binding, pos)?));
                        }
                        Some(e) => out.push(Some(self.to_elem(e, binding)?)),
                    }
                }
                Pat::Array(out, rest)
            }
            Expr::Object(props) => {
                let mut out = Vec::new();
                let mut rest = None;
                for p in props {
                    if rest.is_some() {
                        return self.error("Rest element must be last element", pos);
                    }
                    match p {
                        Prop::Init(k, e) => out.push((k, self.to_elem(e, binding)?)),
                        Prop::Proto(e) => out.push((PropName::Static(a::PROTO), self.to_elem(e, binding)?)),
                        Prop::Shorthand(n, at, init) => {
                            self.check_binding(n, at)?;
                            out.push((PropName::Static(n), Elem { pat: Pat::Ident(n, at), init }));
                        }
                        Prop::Spread(e) => {
                            let p = self.to_pat(e, binding, pos)?;
                            if matches!(p, Pat::Array(..) | Pat::Object(..)) {
                                return self.error("`...` must be followed by an assignable reference in assignment contexts", pos);
                            }
                            rest = Some(Box::new(p));
                        }
                        _ => return self.error(BAD_PATTERN, pos),
                    }
                }
                Pat::Object(out, rest)
            }
            _ if binding => return self.error(BAD_PATTERN, pos),
            Expr::Paren(inner) => match self.to_pat(*inner, false, pos)? {
                Pat::Array(..) | Pat::Object(..) => return self.error(BAD_PATTERN, pos),
                p => p,
            },
            e @ (Expr::Member { .. } | Expr::Index { .. } | Expr::Private { .. } | Expr::SuperMember(..) | Expr::SuperIndex(..)) => {
                Pat::Expr(Box::new(e))
            }
            _ => return self.error(BAD_PATTERN, pos),
        })
    }

    fn to_elem(&self, e: Expr, binding: bool) -> R<Elem> {
        let pos = self.tok.start;
        match e {
            Expr::Assign(AssignOp::Plain, parts, at) => {
                if binding {
                    check_only_bindings(&parts.0).map_err(|_| SyntaxError { message: BAD_PATTERN.into(), pos: at })?;
                }
                Ok(Elem { pat: parts.0, init: Some(parts.1) })
            }
            e => Ok(Elem { pat: self.to_pat(e, binding, pos)?, init: None }),
        }
    }

    // ---- expressions --------------------------------------------------

    pub fn expression(&mut self) -> R<Expr> {
        let first = self.assign()?;
        if !self.is(P::Comma) {
            return Ok(first);
        }
        let mut list = vec![first];
        while self.eat(P::Comma)? {
            list.push(self.assign()?);
        }
        list.shrink_to_fit();
        Ok(Expr::Seq(list))
    }

    /// An expression in brackets, where `in` is always an operator.
    fn expression_in(&mut self) -> R<Expr> {
        let no_in = std::mem::replace(&mut self.no_in, false);
        let e = self.expression();
        self.no_in = no_in;
        e
    }
    fn assign_in(&mut self) -> R<Expr> {
        let no_in = std::mem::replace(&mut self.no_in, false);
        let e = self.assign();
        self.no_in = no_in;
        e
    }

    /// An assignment expression that is not part of a possible pattern.
    fn assign(&mut self) -> R<Expr> {
        let saved = self.cover.take();
        let e = self.assign_cover()?;
        if let Some((pos, m)) = self.cover {
            return self.error(m, pos);
        }
        self.cover = saved;
        Ok(e)
    }

    fn assign_cover(&mut self) -> R<Expr> {
        self.deeper()?;
        let e = self.assign_inner();
        self.depth = self.depth.saturating_sub(1);
        e
    }

    fn assign_inner(&mut self) -> R<Expr> {
        let start = self.tok.start;
        if self.is_word(a::YIELD) && self.cx.is_generator {
            return self.yield_expr();
        }
        if let Tok::Ident(w) = self.tok.t {
            if w == a::ASYNC && !self.tok.odd {
                let next = self.peek()?;
                if !next.nl {
                    if let Tok::Ident(p) = next.t {
                        // `async x => …`
                        if p != a::FUNCTION && !p.is_reserved() {
                            self.advance()?;
                            let pos = self.tok.start;
                            self.advance()?;
                            return self.arrow(vec![Expr::Ident(p, pos)], None, start, true);
                        }
                    }
                }
            }
            if self.check_ident(w, start).is_ok() && self.peek()?.t == Tok::Punct(P::Arrow) {
                self.advance()?;
                return self.arrow(vec![Expr::Ident(w, start)], None, start, false);
            }
        }
        self.arrow_at = start;
        let outer_cover = self.cover.take();
        let left = self.conditional()?;
        self.arrow_at = u32::MAX;
        let in_paren = matches!(left, Expr::Paren(_));
        if let Expr::Func(f) = &left {
            if f.kind == FuncKind::Arrow && f.start == start {
                self.cover = outer_cover;
                return Ok(left);
            }
        }
        let op = match self.tok.t {
            Tok::Punct(p) => assign_op(p),
            _ => None,
        };
        let Some(op) = op else {
            self.cover = outer_cover.or(self.cover);
            return Ok(left);
        };
        let pos = self.tok.start;
        let target = match left {
            Expr::Array(_) | Expr::Object(_) if op == AssignOp::Plain => {
                self.cover = None;
                self.to_pat(left, false, start)?
            }
            _ => self.simple_target(left, start, BAD_TARGET, matches!(op, AssignOp::Logical(_)))?,
        };
        self.advance()?;
        self.cover = None;
        let mut value = self.assign()?;
        self.cover = outer_cover;
        if in_paren && matches!(value, Expr::Func(_) | Expr::Class(_)) {
            // `(f) = function () {}` does not name the function.
            value = Expr::Seq(vec![value]);
        }
        Ok(Expr::Assign(op, Box::new((target, value)), pos))
    }

    /// A target of `++`, compound assignment or `for`.
    fn simple_target(&self, e: Expr, pos: u32, message: &str, logical: bool) -> R<Pat> {
        let mut inner = &e;
        while let Expr::Paren(p) = inner {
            inner = p;
        }
        match inner {
            Expr::Ident(..) | Expr::Member { .. } | Expr::Index { .. } | Expr::Private { .. } | Expr::SuperMember(..)
            | Expr::SuperIndex(..) => self.to_pat(e, false, pos),
            // An old web compatibility rule makes `f() = 1` fail only at run time.
            Expr::Call { .. } if !self.cx.strict && !logical => Ok(Pat::Expr(Box::new(e))),
            _ => self.error(message, pos),
        }
    }

    /// Notes a `yield` or `await` expression, which parameters cannot have.
    fn suspend(&mut self) -> R<()> {
        self.suspends = Some(self.tok.start);
        if self.in_params {
            return self.error("Yield or await expression not allowed in formal parameter", self.tok.start);
        }
        Ok(())
    }

    fn yield_expr(&mut self) -> R<Expr> {
        self.suspend()?;
        self.advance()?;
        let mut delegate = false;
        let mut arg = None;
        if !self.tok.nl {
            delegate = self.eat(P::Mul)?;
            let ends = matches!(
                self.tok.t,
                Tok::Eof | Tok::Punct(P::RParen | P::RBracket | P::RBrace | P::Comma | P::Semi | P::Colon)
            ) || self.is_word(a::IN)
                || self.is_word(a::OF);
            if delegate || !ends {
                arg = Some(Box::new(self.assign()?));
            }
        }
        Ok(Expr::Yield { arg, delegate })
    }

    fn conditional(&mut self) -> R<Expr> {
        let test = self.binary(0)?;
        if !self.is(P::Question) || matches!(&test, Expr::Func(f) if f.kind == FuncKind::Arrow) {
            return Ok(test);
        }
        self.advance()?;
        let yes = self.assign_in()?;
        self.expect(P::Colon)?;
        let no = self.assign()?;
        Ok(Expr::Cond(Box::new((test, yes, no))))
    }

    fn binary(&mut self, min: u8) -> R<Expr> {
        let start = self.tok.start;
        let mut left = if let Tok::Private(name) = self.tok.t {
            // `#name in object`
            self.use_private(name, start)?;
            self.advance()?;
            if !self.is_word(a::IN) || self.no_in || min > 8 {
                return self.unexpected();
            }
            self.advance()?;
            let right = self.binary(8)?;
            Expr::PrivateIn(name, Box::new(right), start)
        } else {
            self.unary()?
        };
        if matches!(&left, Expr::Func(f) if f.kind == FuncKind::Arrow) {
            return Ok(left);
        }
        let mut last_logical = None;
        loop {
            if self.tok.odd && matches!(self.tok.t, Tok::Ident(_)) {
                return Ok(left);
            }
            let Some((prec, op)) = binary_op(&self.tok.t) else { return Ok(left) };
            if prec <= min || (self.no_in && self.is_word(a::IN)) {
                return Ok(left);
            }
            let pos = self.tok.start;
            self.advance()?;
            let right = self.binary(if op == Ok(BinOp::Exp) { prec - 1 } else { prec })?;
            match op {
                Ok(BinOp::Exp) if matches!(left, Expr::Unary(..) | Expr::Await(_)) => {
                    let m = "Unary operator used immediately before exponentiation expression. Parenthesis must be used to disambiguate operator precedence";
                    return self.error(m, start);
                }
                Ok(op) => left = Expr::Binary(op, Box::new((left, right)), pos),
                Err(op) => {
                    // `??` cannot be mixed with the others without parentheses.
                    let mixes = |e: &Expr| matches!(e, Expr::Logical(o, _) if (*o == LogicalOp::Nullish) != (op == LogicalOp::Nullish));
                    if mixes(&right) || (mixes(&left) && last_logical.is_some()) {
                        return self.error(describe(&self.tok, self.atoms, &self.lexer.src), pos);
                    }
                    last_logical = Some(op);
                    left = Expr::Logical(op, Box::new((left, right)));
                }
            }
        }
    }

    fn unary(&mut self) -> R<Expr> {
        let start = self.tok.start;
        let op = match self.tok.t {
            Tok::Punct(P::Sub) => UnaryOp::Neg,
            Tok::Punct(P::Add) => UnaryOp::Plus,
            Tok::Punct(P::Not) => UnaryOp::Not,
            Tok::Punct(P::Tilde) => UnaryOp::BitNot,
            Tok::Ident(w) if !self.tok.odd => match w {
                a::TYPEOF => UnaryOp::TypeOf,
                a::VOID => UnaryOp::Void,
                a::DELETE => UnaryOp::Delete,
                a::AWAIT if self.cx.is_async => {
                    self.suspend()?;
                    self.advance()?;
                    self.deeper()?;
                    let e = self.unary()?;
                    self.depth = self.depth.saturating_sub(1);
                    return Ok(Expr::Await(Box::new(e)));
                }
                _ => return self.postfix(),
            },
            Tok::Punct(p @ (P::Inc | P::Dec)) => {
                self.advance()?;
                let at = self.tok.start;
                let e = self.unary()?;
                let target = self.simple_target(e, at, "Invalid left-hand side expression in prefix operation", false)?;
                return Ok(Expr::Update { dec: p == P::Dec, prefix: true, target: Box::new(pat_expr(target)), pos: start });
            }
            _ => return self.postfix(),
        };
        self.advance()?;
        self.deeper()?;
        let e = self.unary()?;
        self.depth = self.depth.saturating_sub(1);
        if op == UnaryOp::Delete {
            let mut inner = &e;
            while let Expr::Paren(p) = inner {
                inner = p;
            }
            let private = |e: &Expr| matches!(e, Expr::Private { .. });
            if private(inner) || matches!(inner, Expr::Chain(c) if private(c)) {
                return self.error("Private fields can not be deleted", start);
            }
            if self.cx.strict && matches!(inner, Expr::Ident(..)) {
                return self.error("Delete of an unqualified identifier in strict mode.", start);
            }
        }
        // Constant folding for the numbers written most often.
        if let (UnaryOp::Neg, Expr::Num(n)) = (op, &e) {
            if !self.is(P::Exp) {
                return Ok(Expr::Num(-n));
            }
        }
        Ok(Expr::Unary(op, Box::new(e)))
    }

    fn postfix(&mut self) -> R<Expr> {
        let start = self.tok.start;
        let e = self.left_hand_side()?;
        if let Tok::Punct(p @ (P::Inc | P::Dec)) = self.tok.t {
            if !self.tok.nl {
                let target = self.simple_target(e, start, "Invalid left-hand side expression in postfix operation", false)?;
                self.advance()?;
                return Ok(Expr::Update { dec: p == P::Dec, prefix: false, target: Box::new(pat_expr(target)), pos: start });
            }
        }
        Ok(e)
    }

    fn arguments(&mut self) -> R<Vec<Expr>> {
        self.expect(P::LParen)?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut args = Vec::new();
        while !self.is(P::RParen) {
            if self.eat(P::Ellipsis)? {
                args.push(Expr::Spread(Box::new(self.assign()?)));
            } else {
                args.push(self.assign()?);
            }
            if !self.eat(P::Comma)? {
                break;
            }
        }
        self.expect(P::RParen)?;
        self.no_in = no_in;
        Ok(args)
    }

    fn new_expr(&mut self) -> R<Expr> {
        let start = self.tok.start;
        self.advance()?;
        if self.eat(P::Dot)? {
            if !self.is_word(a::TARGET) || !self.cx.new_target {
                return self.error("new.target expression is not allowed here", start);
            }
            self.advance()?;
            return Ok(Expr::NewTarget);
        }
        self.deeper()?;
        let callee = if self.is_word(a::NEW) {
            self.new_expr()?
        } else if self.is_word(a::IMPORT) {
            let next = self.peek()?.t.clone();
            if next != Tok::Punct(P::Dot) || matches!(self.after_next()?.t, Tok::Ident(a::DEFER | a::SOURCE)) {
                return self.error("Cannot use new with import", start);
            }
            self.primary()?
        } else {
            self.primary()?
        };
        self.depth = self.depth.saturating_sub(1);
        let callee = self.members(callee, start, false)?;
        let args = if self.is(P::LParen) { self.arguments()? } else { Vec::new() };
        Ok(Expr::New { callee: Box::new(callee), args: args.into(), pos: start })
    }

    fn left_hand_side(&mut self) -> R<Expr> {
        let start = self.tok.start;
        let e = if self.is_word(a::NEW) { self.new_expr()? } else { self.primary()? };
        if matches!(&e, Expr::Func(f) if f.kind == FuncKind::Arrow) {
            return Ok(e);
        }
        self.members(e, start, true)
    }

    /// Member accesses, calls and templates after an expression.
    fn members(&mut self, mut e: Expr, start: u32, calls: bool) -> R<Expr> {
        let mut chain = false;
        let mut optional = false;
        loop {
            let pos = self.tok.start;
            match self.tok.t {
                Tok::Punct(P::QuestionDot) if calls => {
                    self.advance()?;
                    (chain, optional) = (true, true);
                    match self.tok.t {
                        Tok::Punct(P::LParen | P::LBracket) => continue,
                        Tok::Ident(name) => {
                            self.advance()?;
                            e = Expr::Member { obj: Box::new(e), name, optional: true, pos };
                        }
                        Tok::Private(name) => {
                            self.use_private(name, pos)?;
                            self.advance()?;
                            e = Expr::Private { obj: Box::new(e), name, optional: true, pos };
                        }
                        Tok::Template { .. } => return self.error("Invalid tagged template on optional chain", pos),
                        _ => return self.unexpected(),
                    }
                }
                Tok::Punct(P::Dot) => {
                    self.advance()?;
                    match self.tok.t {
                        Tok::Ident(name) => e = Expr::Member { obj: Box::new(e), name, optional: false, pos: self.tok.start },
                        Tok::Private(name) => {
                            self.use_private(name, pos)?;
                            e = Expr::Private { obj: Box::new(e), name, optional: false, pos };
                        }
                        _ => return self.unexpected(),
                    }
                    self.advance()?;
                }
                Tok::Punct(P::LBracket) => {
                    self.advance()?;
                    let key = self.expression_in()?;
                    self.expect(P::RBracket)?;
                    e = match key {
                        // `a["b"]` is `a.b`, except for array indices.
                        Expr::Str(s) if self.atoms.get(s).array_index().is_none() => {
                            Expr::Member { obj: Box::new(e), name: s, optional, pos }
                        }
                        key => Expr::Index { obj: Box::new(e), key: Box::new(key), optional, pos },
                    };
                }
                Tok::Punct(P::LParen) if calls => {
                    let is_async = matches!(e, Expr::Ident(a::ASYNC, at) if at == start && start == self.arrow_at)
                        && !self.tok.nl
                        && self.prev_end - start == 5;
                    if is_async {
                        if let Some(f) = self.async_arrow(start)? {
                            match f {
                                Ok(arrow) => return Ok(arrow),
                                Err(args) => e = Expr::Call { callee: Box::new(e), args: args.into(), optional, pos },
                            }
                        }
                    } else {
                        let args = self.arguments()?;
                        e = Expr::Call { callee: Box::new(e), args: args.into(), optional, pos };
                    }
                }
                Tok::Template { .. } => {
                    if chain {
                        return self.error("Invalid tagged template on optional chain", pos);
                    }
                    let (cooked, raw, args) = self.template_parts(true)?;
                    e = Expr::TaggedTemplate(Box::new(Tagged { tag: e, cooked, raw, args, pos }));
                }
                _ => return Ok(if chain { Expr::Chain(Box::new(e)) } else { e }),
            }
            optional = false;
        }
    }

    /// `async (…)`: the parameters of an arrow function, or else arguments.
    #[allow(clippy::type_complexity)]
    fn async_arrow(&mut self, start: u32) -> R<Option<Result<Expr, Vec<Expr>>>> {
        let outer_cover = self.cover.take();
        let no_in = std::mem::replace(&mut self.no_in, false);
        let (mut args, mut rest_last, mut trailing) = (Vec::new(), false, false);
        self.expect(P::LParen)?;
        while !self.is(P::RParen) {
            rest_last = self.eat(P::Ellipsis)?;
            let e = self.assign_cover()?;
            args.push(if rest_last { Expr::Spread(Box::new(e)) } else { e });
            trailing = self.eat(P::Comma)?;
            if !trailing {
                break;
            }
        }
        self.expect(P::RParen)?;
        self.no_in = no_in;
        if self.is(P::Arrow) && !self.tok.nl {
            self.cover = outer_cover;
            let mut rest = None;
            if rest_last {
                let Some(Expr::Spread(r)) = args.pop() else { return self.unexpected() };
                if trailing {
                    return self.error("Rest parameter must be last formal parameter", start);
                }
                rest = Some(self.to_pat(*r, true, start)?);
            }
            return Ok(Some(Ok(self.arrow(args, rest, start, true)?)));
        }
        if let Some((pos, m)) = self.cover {
            return self.error(m, pos);
        }
        self.cover = outer_cover;
        Ok(Some(Err(args)))
    }

    #[allow(clippy::type_complexity)]
    fn template_parts(&mut self, tagged: bool) -> R<(Vec<Option<Atom>>, Vec<Atom>, Vec<Expr>)> {
        let (mut cooked, mut raws, mut args) = (Vec::new(), Vec::new(), Vec::new());
        loop {
            let Tok::Template { cooked: c, raw, tail } = self.tok.t else { return self.unexpected() };
            if c.is_none() && !tagged {
                return self.error("Invalid escape sequence in template", self.tok.start);
            }
            cooked.push(c);
            raws.push(raw);
            self.advance()?;
            if tail {
                return Ok((cooked, raws, args));
            }
            args.push(self.expression_in()?);
            if !self.is(P::RBrace) {
                return self.unexpected();
            }
            // The brace continues the template instead of being a token.
            self.peeked = None;
            self.lexer.pos = self.tok.end as usize;
            self.tok.t = self.lexer.template(self.atoms)?;
            self.tok.end = self.lexer.pos as u32;
        }
    }

    fn primary(&mut self) -> R<Expr> {
        let start = self.tok.start;
        let e = match self.tok.t.clone() {
            Tok::Num(n) => {
                if self.tok.odd && self.cx.strict {
                    return self.error("Octal literals are not allowed in strict mode.", start);
                }
                Expr::Num(n)
            }
            Tok::Str(s) => {
                if self.tok.odd && self.cx.strict {
                    return self.error("Octal escape sequences are not allowed in strict mode.", start);
                }
                Expr::Str(s)
            }
            Tok::BigInt(s) => Expr::BigInt(s),
            Tok::Template { .. } => {
                let (cooked, _, args) = self.template_parts(false)?;
                return Ok(Expr::Template(Box::new((cooked.into_iter().flatten().collect(), args))));
            }
            Tok::Punct(P::LParen) => return self.paren(),
            Tok::Punct(P::LBracket) => {
                self.advance()?;
                let no_in = std::mem::replace(&mut self.no_in, false);
                let mut items = Vec::new();
                while !self.is(P::RBracket) {
                    if self.eat(P::Comma)? {
                        items.push(None);
                        continue;
                    }
                    let spread = self.eat(P::Ellipsis)?;
                    let e = self.assign_cover()?;
                    if !self.is(P::RBracket) {
                        self.expect(P::Comma)?;
                        // `[...a,]` is an array, but not a pattern. No pattern
                        // comes from a sequence, which here changes nothing else.
                        if spread && self.is(P::RBracket) {
                            items.push(Some(Expr::Spread(Box::new(Expr::Seq(vec![e])))));
                            continue;
                        }
                    }
                    items.push(Some(if spread { Expr::Spread(Box::new(e)) } else { e }));
                }
                self.advance()?;
                self.no_in = no_in;
                items.shrink_to_fit();
                return Ok(Expr::Array(items));
            }
            Tok::Punct(P::LBrace) => return self.object(),
            Tok::Punct(P::Div | P::DivAssign) => {
                self.peeked = None;
                let t = self.lexer.regex(start, self.atoms)?;
                let Tok::Regex { body, flags } = t else { return self.unexpected() };
                self.tok.end = self.lexer.pos as u32;
                let (b, f) = (self.atoms.get(body).clone(), self.atoms.get(flags).clone());
                if let Some(m) = (!self.known).then(|| crate::regex::Regex::new(&b, &f).err()).flatten() {
                    return self.error(format!("Invalid regular expression: /{b}/{f}: {m}"), start);
                }
                self.advance()?;
                return Ok(Expr::Regex(body, flags));
            }
            Tok::Ident(w) if !self.tok.odd => match w {
                a::FUNCTION => {
                    self.advance()?;
                    return Ok(Expr::Func(self.function_after_keyword(start, false, false)?));
                }
                a::ASYNC if matches!(self.peek()?, Token { t: Tok::Ident(a::FUNCTION), nl: false, odd: false, .. }) => {
                    self.advance()?;
                    self.advance()?;
                    return Ok(Expr::Func(self.function_after_keyword(start, true, false)?));
                }
                a::CLASS => return Ok(Expr::Class(Box::new(self.class(false)?))),
                a::THIS => Expr::This(start),
                a::NULL => Expr::Null,
                a::TRUE => Expr::Bool(true),
                a::FALSE => Expr::Bool(false),
                a::SUPER => return self.super_expr(),
                a::NEW => return self.new_expr(),
                a::IMPORT => return self.import_expr(),
                _ => {
                    if self.check_ident(w, start).is_err() {
                        return self.unexpected();
                    }
                    if w == a::AWAIT {
                        self.await_name = Some(start);
                    }
                    Expr::Ident(w, start)
                }
            },
            Tok::Ident(w) => {
                self.check_ident(w, start)?;
                Expr::Ident(w, start)
            }
            _ => return self.unexpected(),
        };
        self.advance()?;
        Ok(e)
    }

    fn paren(&mut self) -> R<Expr> {
        let start = self.tok.start;
        let can_arrow = self.arrow_at == start;
        self.advance()?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let outer_cover = self.cover.take();
        let (mut list, mut rest, mut trailing) = (Vec::new(), None, false);
        while !self.is(P::RParen) {
            if can_arrow && self.eat(P::Ellipsis)? {
                rest = Some(self.binding_pattern()?);
                trailing = false;
                break;
            }
            list.push(self.assign_cover()?);
            trailing = self.eat(P::Comma)?;
            if !trailing {
                break;
            }
        }
        self.expect(P::RParen)?;
        self.no_in = no_in;
        if can_arrow && self.is(P::Arrow) {
            self.cover = outer_cover;
            return self.arrow(list, rest, start, false);
        }
        if let Some((pos, m)) = self.cover {
            return self.error(m, pos);
        }
        self.cover = outer_cover;
        if list.is_empty() || trailing || rest.is_some() {
            return self.unexpected();
        }
        let e = if list.len() == 1 { list.remove(0) } else { Expr::Seq(list) };
        Ok(Expr::Paren(Box::new(e)))
    }

    fn super_expr(&mut self) -> R<Expr> {
        let start = self.tok.start;
        self.advance()?;
        let bad = "'super' keyword unexpected here";
        if self.is(P::LParen) {
            if !self.cx.super_call {
                return self.error(bad, start);
            }
            return Ok(Expr::SuperCall(self.arguments()?, start));
        }
        if !self.cx.super_prop {
            return self.error(bad, start);
        }
        if self.eat(P::Dot)? {
            let Tok::Ident(name) = self.tok.t else { return self.unexpected() };
            self.advance()?;
            return Ok(Expr::SuperMember(name, start));
        }
        self.expect(P::LBracket)?;
        let key = self.expression_in()?;
        self.expect(P::RBracket)?;
        Ok(Expr::SuperIndex(Box::new(key), start))
    }

    fn import_expr(&mut self) -> R<Expr> {
        let start = self.tok.start;
        self.advance()?;
        let mut phase = Phase::Evaluation;
        if self.eat(P::Dot)? {
            if self.is_word(a::DEFER) || self.is_word(a::SOURCE) {
                phase = if self.is_word(a::DEFER) { Phase::Defer } else { Phase::Source };
            } else if !self.is_word(a::META) || !self.module {
                return self.error("Cannot use 'import.meta' outside a module", start);
            }
            self.advance()?;
            if phase == Phase::Evaluation {
                return Ok(Expr::ImportMeta);
            }
        }
        self.expect(P::LParen)?;
        let from = self.assign_in()?;
        let mut options = None;
        if self.eat(P::Comma)? && !self.is(P::RParen) {
            options = Some(self.assign_in()?);
            self.eat(P::Comma)?;
        }
        self.expect(P::RParen)?;
        Ok(Expr::Import(Box::new((from, options)), phase))
    }

    /// A property name. Private names are only allowed in classes.
    fn prop_name(&mut self, private: bool) -> R<PropName> {
        let n = match self.tok.t {
            Tok::Ident(w) => PropName::Static(w),
            Tok::Str(s) => {
                if self.tok.odd && self.cx.strict {
                    return self.error("Octal escape sequences are not allowed in strict mode.", self.tok.start);
                }
                PropName::Static(s)
            }
            Tok::Num(n) => {
                if self.tok.odd && self.cx.strict {
                    return self.error("Octal literals are not allowed in strict mode.", self.tok.start);
                }
                PropName::Num(n)
            }
            Tok::BigInt(s) => {
                let text = self.atoms.get(s).to_string();
                let digits = crate::bigint::BigInt::parse_literal(&text).map(|b| b.to_string_radix(10));
                PropName::Static(self.atoms.intern(&digits.unwrap_or(text)))
            }
            Tok::Private(s) if private => PropName::Private(s),
            Tok::Punct(P::LBracket) => {
                self.advance()?;
                let e = self.assign_in()?;
                self.expect(P::RBracket)?;
                return Ok(PropName::Computed(Box::new(e)));
            }
            _ => return self.unexpected(),
        };
        self.advance()?;
        Ok(n)
    }

    /// Whether the current token ends a property name, so that a word like
    /// `get` before it is the name itself.
    fn ends_name(&self) -> bool {
        matches!(
            self.tok.t,
            Tok::Punct(P::LParen | P::Comma | P::RBrace | P::Colon | P::Assign | P::Semi) | Tok::Eof
        )
    }

    fn object(&mut self) -> R<Expr> {
        self.advance()?;
        let no_in = std::mem::replace(&mut self.no_in, false);
        let mut props = Vec::new();
        let mut has_proto = false;
        while !self.is(P::RBrace) {
            if self.eat(P::Ellipsis)? {
                let mut e = self.assign_cover()?;
                if self.is(P::Comma) {
                    // Not possible in a pattern; a sequence cannot be one.
                    e = Expr::Seq(vec![e]);
                }
                props.push(Prop::Spread(e));
            } else {
                let p = self.property(&mut has_proto)?;
                props.push(p);
            }
            if !self.is(P::RBrace) {
                self.expect(P::Comma)?;
            }
        }
        props.shrink_to_fit();
        self.advance()?;
        self.no_in = no_in;
        Ok(Expr::Object(props))
    }

    fn property(&mut self, has_proto: &mut bool) -> R<Prop> {
        let first = self.tok.clone();
        let start = first.start;
        let (mut is_async, mut is_generator, mut accessor) = (false, false, None);
        let mut key = None;
        if let (Tok::Ident(w @ (a::GET | a::SET | a::ASYNC)), false) = (&first.t, first.odd) {
            self.advance()?;
            if self.ends_name() || (*w == a::ASYNC && self.tok.nl) {
                key = Some(PropName::Static(*w));
            } else if *w == a::ASYNC {
                is_async = true;
            } else {
                accessor = Some(*w);
            }
        }
        if key.is_none() && accessor.is_none() && self.eat(P::Mul)? {
            is_generator = true;
        }
        let key = match key {
            Some(k) => k,
            None => self.prop_name(false)?,
        };
        if let Some(w) = accessor {
            let kind = if w == a::GET { FuncKind::Getter } else { FuncKind::Setter };
            let f = self.function(self.method_head(kind, false, false, start))?;
            return Ok(if w == a::GET { Prop::Getter(key, f) } else { Prop::Setter(key, f) });
        }
        if is_async || is_generator || self.is(P::LParen) {
            let f = self.function(self.method_head(FuncKind::Method, is_async, is_generator, start))?;
            return Ok(Prop::Method(key, f));
        }
        if self.eat(P::Colon)? {
            let value = self.assign_cover()?;
            if matches!(key, PropName::Static(a::PROTO)) {
                if std::mem::replace(has_proto, true) {
                    self.cover.get_or_insert((start, "Duplicate __proto__ fields are not allowed in object literals"));
                }
                return Ok(Prop::Proto(value));
            }
            return Ok(Prop::Init(key, value));
        }
        let Tok::Ident(w) = first.t else { return self.unexpected() };
        if self.check_ident(w, start).is_err() {
            return self.error(describe(&first, self.atoms, &self.lexer.src), start);
        }
        let mut init = None;
        if self.is(P::Assign) {
            self.cover.get_or_insert((self.tok.start, BAD_SHORTHAND));
            self.advance()?;
            init = Some(self.assign_in()?);
        }
        Ok(Prop::Shorthand(w, start, init))
    }

    fn method_head(&self, kind: FuncKind, is_async: bool, is_generator: bool, start: u32) -> FuncHead {
        FuncHead { name: None, kind, is_async, is_generator, self_name: false, start }
    }

    // ---- classes ------------------------------------------------------

    fn use_private(&mut self, name: Atom, pos: u32) -> R<()> {
        if let Some(c) = self.privates.last_mut() {
            c.used.push((name, pos));
        } else if !self.known && !self.outer_privates.contains(&name) {
            let m = format!("Private field '{}' must be declared in an enclosing class", self.atoms.get(name));
            return self.error(m, pos);
        }
        Ok(())
    }

    fn class(&mut self, declaration: bool) -> R<Class> {
        let start = self.tok.start;
        self.advance()?;
        let outer = self.cx;
        self.cx.strict = true;
        let mut name = None;
        if matches!(self.tok.t, Tok::Ident(w) if w != a::EXTENDS) {
            name = Some(self.binding_ident()?.0);
        } else if declaration {
            return self.unexpected();
        }
        let parent = if self.eat_word(a::EXTENDS)? { Some(self.left_hand_side()?) } else { None };
        if matches!(&parent, Some(Expr::Func(f)) if f.kind == FuncKind::Arrow) {
            return self.unexpected();
        }
        // The names declared here are not visible in `extends`.
        let base = self.privates.len();
        self.privates.push(Privates { declared: Vec::new(), used: Vec::new() });
        self.expect(P::LBrace)?;
        let mut c = Class { name, parent, constructor: None, members: Vec::new(), start, end: 0, scope: Cell::new(NO_SCOPE) };
        while !self.is(P::RBrace) {
            if self.eat(P::Semi)? {
                continue;
            }
            self.member(&mut c)?;
        }
        self.cx = outer;
        self.advance()?;
        c.end = self.prev_end;
        // Names not declared here must belong to an outer class.
        let Some(mine) = self.privates.pop() else { return self.unexpected() };
        for (n, pos) in mine.used {
            if self.known || mine.declared.iter().any(|d| d.0 == n) || self.outer_privates.contains(&n) {
                continue;
            }
            if base == 0 {
                let m = format!("Private field '{}' must be declared in an enclosing class", self.atoms.get(n));
                return self.error(m, pos);
            }
            self.privates[base - 1].used.push((n, pos));
        }
        Ok(c)
    }

    fn member(&mut self, c: &mut Class) -> R<()> {
        let mut start = self.tok.start;
        let mut key = None;
        let mut is_static = false;
        if self.is_word(a::STATIC) {
            self.advance()?;
            if self.ends_name() {
                key = Some(PropName::Static(a::STATIC));
            } else {
                is_static = true;
                start = self.tok.start;
                if self.is(P::LBrace) {
                    let f = self.static_block(start)?;
                    c.members.push(Member { is_static, name: PropName::Static(a::EMPTY), kind: MemberKind::Block(f) });
                    return Ok(());
                }
            }
        }
        let (mut is_async, mut is_generator, mut modifier) = (false, false, None);
        if let (None, Tok::Ident(w @ (a::GET | a::SET | a::ASYNC | a::ACCESSOR)), false) = (&key, &self.tok.t, self.tok.odd) {
            let w = *w;
            self.advance()?;
            let alone = self.ends_name() || (self.tok.nl && (w == a::ASYNC || w == a::ACCESSOR));
            if alone || (w != a::ASYNC && self.is(P::Mul)) {
                key = Some(PropName::Static(w));
            } else if w == a::ASYNC {
                is_async = true;
            } else {
                modifier = Some(w);
            }
        }
        if key.is_none() && modifier.is_none() && self.eat(P::Mul)? {
            is_generator = true;
        }
        let name = match key {
            Some(k) => k,
            None => self.prop_name(true)?,
        };
        let is_named = |n: Atom| matches!(name, PropName::Static(s) if s == n);
        let is_constructor = !is_static && is_named(a::CONSTRUCTOR);
        let is_method = is_async || is_generator || self.is(P::LParen);
        if matches!(name, PropName::Private(p) if self.atoms.get(p).is("#constructor")) {
            return self.error("Classes may not have a private field named '#constructor'", start);
        }
        if is_static && is_named(a::PROTOTYPE) {
            return self.error("Classes may not have a static property named 'prototype'", start);
        }
        // 0 is a method or field, 1 a getter, 2 a setter; 4 marks statics.
        if let PropName::Private(p) = name {
            let half = match modifier {
                Some(a::GET) => 1,
                Some(a::SET) => 2,
                _ => 0,
            };
            let kind = half + if is_static { 4 } else { 0 };
            let Some(mine) = self.privates.last_mut() else { return self.unexpected() };
            let clash = mine.declared.iter().any(|&(n, k)| n == p && !(half != 0 && k & 3 != 0 && k ^ kind == 3));
            if clash {
                let m = format!("Identifier '{}' has already been declared", self.atoms.get(p));
                return self.error(m, start);
            }
            mine.declared.push((p, kind));
        }
        if let Some(w @ (a::GET | a::SET)) = modifier {
            if is_constructor {
                return self.error("Class constructor may not be an accessor", start);
            }
            let kind = if w == a::GET { FuncKind::Getter } else { FuncKind::Setter };
            let f = self.function(self.method_head(kind, false, false, start))?;
            let kind = if w == a::GET { MemberKind::Getter(f) } else { MemberKind::Setter(f) };
            c.members.push(Member { is_static, name, kind });
            return Ok(());
        }
        if is_method {
            if is_constructor {
                if is_async || is_generator {
                    return self.error("Class constructor may not be a generator or async method", start);
                }
                if c.constructor.is_some() {
                    return self.error("A class may only have one constructor", start);
                }
                let kind = if c.parent.is_some() { FuncKind::DerivedConstructor } else { FuncKind::Constructor };
                c.constructor = Some(self.function(self.method_head(kind, false, false, start))?);
                return Ok(());
            }
            let f = self.function(self.method_head(FuncKind::Method, is_async, is_generator, start))?;
            c.members.push(Member { is_static, name, kind: MemberKind::Method(f) });
            return Ok(());
        }
        // A field.
        if is_named(a::CONSTRUCTOR) || (is_static && is_named(a::PROTOTYPE)) {
            return self.error("Classes may not have a field named 'constructor'", start);
        }
        let mut init = None;
        if self.is(P::Assign) {
            let h = self.method_head(FuncKind::ClassInit, false, false, start);
            let saved = self.enter(&h);
            self.cx.no_arguments = true;
            self.advance()?;
            init = Some(self.finish_function(h, Vec::new(), None, saved, false)?);
        }
        self.semicolon()?;
        let kind = if modifier == Some(a::ACCESSOR) { MemberKind::Accessor(init) } else { MemberKind::Field(init) };
        c.members.push(Member { is_static, name, kind });
        Ok(())
    }

    fn static_block(&mut self, start: u32) -> R<Rc<Func>> {
        let h = self.method_head(FuncKind::ClassInit, false, false, start);
        self.deeper()?;
        let saved = self.enter(&h);
        self.cx.no_arguments = true;
        self.cx.no_await = true;
        self.cx.in_func = false;
        self.advance()?;
        self.finish_function(h, Vec::new(), None, saved, true)
    }

    // ---- statements ---------------------------------------------------

    fn is_let_declaration(&mut self) -> R<bool> {
        if !self.is_word(a::LET) {
            return Ok(false);
        }
        let strict = self.cx.strict;
        let next = self.peek()?;
        Ok(match next.t {
            Tok::Punct(P::LBracket | P::LBrace) => true,
            Tok::Ident(w) => next.odd || !(w.is_reserved() || w == a::OF && !strict) || w == a::OF,
            _ => false,
        })
    }

    /// A statement or declaration.
    fn statement_item(&mut self) -> R<Stmt> {
        let start = self.tok.start;
        if let (&Tok::Ident(w), false) = (&self.tok.t, self.tok.odd) {
            match w {
                a::FUNCTION => {
                    self.advance()?;
                    return Ok(Stmt::Func(self.function_after_keyword(start, false, true)?));
                }
                a::ASYNC if matches!(self.peek()?, Token { t: Tok::Ident(a::FUNCTION), nl: false, odd: false, .. }) => {
                    self.advance()?;
                    self.advance()?;
                    return Ok(Stmt::Func(self.function_after_keyword(start, true, true)?));
                }
                a::CLASS => return Ok(Stmt::Class(Box::new(self.class(true)?))),
                a::CONST => return self.lexical(VarKind::Const),
                a::LET if self.is_let_declaration()? => return self.lexical(VarKind::Let),
                a::IMPORT => {
                    let next = &self.peek()?.t;
                    if !matches!(next, Tok::Punct(P::LParen | P::Dot)) {
                        return self.import();
                    }
                }
                a::EXPORT => return self.export(),
                a::USING | a::AWAIT => {
                    if let Some(kind) = self.using_kind()? {
                        if self.no_using {
                            return self.error("'using' declarations are not allowed at the top level of scripts and cases", start);
                        }
                        if kind == VarKind::AwaitUsing {
                            self.suspend()?;
                            self.advance()?;
                        }
                        return self.lexical(kind);
                    }
                }
                _ => {}
            }
        }
        self.statement()
    }

    /// Whether `using x` or `await using x` starts here.
    fn using_kind(&mut self) -> R<Option<VarKind>> {
        let is_await = self.is_word(a::AWAIT);
        if !(is_await && self.cx.is_async || self.is_word(a::USING)) {
            return Ok(None);
        }
        let names = |t: &Token| matches!(t.t, Tok::Ident(w) if !t.nl && (t.odd || !w.is_reserved()));
        let next = self.peek()?.clone();
        if !is_await {
            return Ok(names(&next).then_some(VarKind::Using));
        }
        if next.t != Tok::Ident(a::USING) || next.odd || next.nl {
            return Ok(None);
        }
        Ok(names(&self.after_next()?).then_some(VarKind::AwaitUsing))
    }
    /// The token after the next one.
    fn after_next(&mut self) -> R<Token> {
        self.peek()?;
        self.lexer.clone().next(self.atoms)
    }

    fn lexical(&mut self, kind: VarKind) -> R<Stmt> {
        self.advance()?;
        let list = self.declarations(kind, false)?;
        self.semicolon()?;
        Ok(Stmt::Var(kind, list))
    }

    fn declarations(&mut self, kind: VarKind, in_for: bool) -> R<Vec<(Pat, Option<Expr>)>> {
        let mut list = Vec::new();
        loop {
            let pos = self.tok.start;
            if kind != VarKind::Var && self.tok.t == Tok::Ident(a::LET) {
                return self.error("let is disallowed as a lexically bound name", pos);
            }
            let pat = self.binding_pattern()?;
            let init = if self.eat(P::Assign)? { Some(self.assign()?) } else { None };
            let for_each = in_for && list.is_empty() && (self.is_word(a::IN) || self.is_word(a::OF));
            if init.is_none() && !for_each {
                if !matches!(pat, Pat::Ident(..)) {
                    return self.error("Missing initializer in destructuring declaration", pos);
                }
                if kind == VarKind::Const {
                    return self.error("Missing initializer in const declaration", self.tok.start);
                }
                if matches!(kind, VarKind::Using | VarKind::AwaitUsing) {
                    return self.error("Missing initializer in using declaration", self.tok.start);
                }
            }
            if matches!(kind, VarKind::Using | VarKind::AwaitUsing) && !matches!(pat, Pat::Ident(..)) {
                return self.error("Patterns are not allowed in using declarations", pos);
            }
            list.push((pat, init));
            if !self.eat(P::Comma)? {
                list.shrink_to_fit();
                return Ok(list);
            }
        }
    }

    fn block(&mut self) -> R<Block> {
        self.expect(P::LBrace)?;
        let outer = std::mem::replace(&mut self.no_using, false);
        let mut stmts = Vec::new();
        while !self.is(P::RBrace) {
            if self.tok.t == Tok::Eof {
                return self.unexpected();
            }
            stmts.push(self.statement_item()?);
        }
        self.no_using = outer;
        self.advance()?;
        stmts.shrink_to_fit();
        Ok(Block { stmts, scope: Cell::new(NO_SCOPE) })
    }

    /// The body of a loop, where `break` and `continue` work.
    fn loop_body(&mut self) -> R<Box<Stmt>> {
        self.labels.loops += 1;
        let s = self.substatement(false)?;
        self.labels.loops -= 1;
        Ok(Box::new(s))
    }

    /// A statement in a position where declarations are not allowed.
    fn substatement(&mut self, in_if: bool) -> R<Stmt> {
        let start = self.tok.start;
        let s = self.single_statement(in_if)?;
        let mut inner = &s;
        while let Stmt::Labeled(_, b) = inner {
            if matches!(**b, Stmt::Func(_)) {
                return self.error("Labelled function declaration cannot appear in a single-statement context", start);
            }
            inner = b;
        }
        Ok(s)
    }
    fn labelled_statement(&mut self) -> R<Stmt> {
        self.single_statement(false)
    }

    fn single_statement(&mut self, in_if: bool) -> R<Stmt> {
        let start = self.tok.start;
        if self.is_word(a::FUNCTION) {
            // Sloppy mode allows a function directly after `if`, as if in a block.
            if in_if && !self.cx.strict {
                self.advance()?;
                if self.is(P::Mul) {
                    return self.unexpected();
                }
                let f = self.function_after_keyword(start, false, true)?;
                return Ok(Stmt::Block(Block { stmts: vec![Stmt::Func(f)], scope: Cell::new(NO_SCOPE) }));
            }
            return self.error("In strict mode code, functions can only be declared at top level or inside a block.", start);
        }
        if self.is_word(a::CLASS) {
            return self.unexpected();
        }
        if self.is_word(a::LET) && self.peek()?.t == Tok::Punct(P::LBracket) {
            return self.error("Lexical declaration cannot appear in a single-statement context", start);
        }
        if self.is_word(a::ASYNC) && matches!(self.peek()?, Token { t: Tok::Ident(a::FUNCTION), nl: false, .. }) {
            return self.error("Async functions can only be declared at the top level or inside a block.", start);
        }
        self.statement()
    }

    fn statement(&mut self) -> R<Stmt> {
        self.deeper()?;
        let s = self.statement_inner();
        self.depth = self.depth.saturating_sub(1);
        s
    }

    fn statement_inner(&mut self) -> R<Stmt> {
        let start = self.tok.start;
        match self.tok.t {
            Tok::Punct(P::LBrace) => return Ok(Stmt::Block(self.block()?)),
            Tok::Punct(P::Semi) => {
                self.advance()?;
                return Ok(Stmt::Empty);
            }
            Tok::Ident(w) if !self.tok.odd => match w {
                a::VAR => {
                    self.advance()?;
                    let list = self.declarations(VarKind::Var, false)?;
                    self.semicolon()?;
                    return Ok(Stmt::Var(VarKind::Var, list));
                }
                a::IF => {
                    self.advance()?;
                    self.expect(P::LParen)?;
                    let test = self.expression_in()?;
                    self.expect(P::RParen)?;
                    let yes = self.substatement(true)?;
                    let no = if self.eat_word(a::ELSE)? { Some(Box::new(self.substatement(true)?)) } else { None };
                    return Ok(Stmt::If(test, Box::new(yes), no));
                }
                a::FOR => return self.for_statement(),
                a::WHILE => {
                    self.advance()?;
                    self.expect(P::LParen)?;
                    let test = self.expression_in()?;
                    self.expect(P::RParen)?;
                    return Ok(Stmt::While(test, self.loop_body()?));
                }
                a::DO => {
                    self.advance()?;
                    let body = self.loop_body()?;
                    self.expect_word(a::WHILE)?;
                    self.expect(P::LParen)?;
                    let test = self.expression_in()?;
                    self.expect(P::RParen)?;
                    self.eat(P::Semi)?;
                    return Ok(Stmt::DoWhile(body, test));
                }
                a::RETURN => {
                    if !self.cx.in_func {
                        return self.error("Illegal return statement", start);
                    }
                    self.advance()?;
                    let ends = self.tok.nl || matches!(self.tok.t, Tok::Eof | Tok::Punct(P::Semi | P::RBrace));
                    let value = if ends { None } else { Some(self.expression_in()?) };
                    self.semicolon()?;
                    return Ok(Stmt::Return(value));
                }
                a::BREAK | a::CONTINUE => return self.jump(w == a::BREAK),
                a::THROW => {
                    self.advance()?;
                    if self.tok.nl {
                        return self.error("Illegal newline after throw", self.prev_end);
                    }
                    let e = self.expression_in()?;
                    self.semicolon()?;
                    return Ok(Stmt::Throw(e, start));
                }
                a::TRY => return self.try_statement(),
                a::SWITCH => return self.switch(),
                a::WITH => {
                    if self.cx.strict {
                        return self.error("Strict mode code may not include a with statement", start);
                    }
                    self.advance()?;
                    self.expect(P::LParen)?;
                    let e = self.expression_in()?;
                    self.expect(P::RParen)?;
                    let body = self.substatement(false)?;
                    return Ok(Stmt::With(e, Box::new(body), Cell::new(NO_SCOPE)));
                }
                a::DEBUGGER => {
                    self.advance()?;
                    self.semicolon()?;
                    return Ok(Stmt::Debugger);
                }
                a::FUNCTION | a::CLASS | a::CONST | a::EXPORT => {
                    return self.unexpected();
                }
                a::IMPORT => {
                    if !matches!(self.peek()?.t, Tok::Punct(P::LParen | P::Dot)) {
                        return self.error("Cannot use import statement outside a module", start);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        // A label may be `arguments` even where the variable is not allowed.
        let no_arguments = std::mem::replace(&mut self.cx.no_arguments, false);
        let is_label = self.is_ident() && self.peek()?.t == Tok::Punct(P::Colon);
        self.cx.no_arguments = no_arguments;
        if is_label {
            let Tok::Ident(label) = self.advance()?.t else { return self.unexpected() };
            self.advance()?;
            if self.labels.names.iter().any(|l| l.0 == label) {
                return self.error(format!("Label '{}' has already been declared", self.atoms.get(label)), start);
            }
            // Labels directly before a loop can be used with `continue`.
            let mut probe = self.is_word(a::FOR) || self.is_word(a::WHILE) || self.is_word(a::DO);
            if !probe && self.is_ident() && self.peek()?.t == Tok::Punct(P::Colon) {
                probe = self.labels_a_loop();
            }
            self.labels.names.push((label, probe));
            let body = if self.is_word(a::FUNCTION) && !self.cx.strict {
                let at = self.tok.start;
                self.advance()?;
                if self.is(P::Mul) {
                    return self.unexpected();
                }
                Stmt::Func(self.function_after_keyword(at, false, true)?)
            } else {
                self.labelled_statement()?
            };
            self.labels.names.pop();
            return Ok(Stmt::Labeled(label, Box::new(body)));
        }
        if self.is_word(a::LET) && self.peek()?.t == Tok::Punct(P::LBracket) {
            return self.unexpected();
        }
        let e = self.expression()?;
        self.semicolon()?;
        Ok(Stmt::Expr(e))
    }

    /// Looks past further labels for the start of a loop.
    fn labels_a_loop(&mut self) -> bool {
        let mut lexer = self.lexer.clone();
        lexer.pos = self.tok.start as usize;
        loop {
            let Ok(t) = lexer.next(self.atoms) else { return false };
            match t.t {
                Tok::Ident(a::FOR | a::WHILE | a::DO) => return true,
                Tok::Ident(_) => match lexer.next(self.atoms) {
                    Ok(Token { t: Tok::Punct(P::Colon), .. }) => {}
                    _ => return false,
                },
                _ => return false,
            }
        }
    }

    fn jump(&mut self, is_break: bool) -> R<Stmt> {
        let start = self.tok.start;
        self.advance()?;
        let mut label = None;
        if let (Tok::Ident(w), false) = (&self.tok.t, self.tok.nl) {
            let w = *w;
            if w != a::ARGUMENTS {
                self.check_ident(w, self.tok.start)?;
            }
            let known = self.labels.names.iter().find(|l| l.0 == w).copied();
            match known {
                Some((_, is_loop)) if is_break || is_loop => label = Some(w),
                Some(_) => {
                    let m = format!("Illegal continue statement: '{}' does not denote an iteration statement", self.atoms.get(w));
                    return self.error(m, start);
                }
                None => return self.error(format!("Undefined label '{}'", self.atoms.get(w)), start),
            }
            self.advance()?;
        }
        if label.is_none() {
            if is_break && self.labels.loops + self.labels.switches == 0 {
                return self.error("Illegal break statement", start);
            }
            if !is_break && self.labels.loops == 0 {
                return self.error("Illegal continue statement: no surrounding iteration statement", start);
            }
        }
        self.semicolon()?;
        Ok(if is_break { Stmt::Break(label) } else { Stmt::Continue(label) })
    }

    fn try_statement(&mut self) -> R<Stmt> {
        self.advance()?;
        let block = self.block()?;
        let (mut param, mut handler, mut finalizer) = (None, None, None);
        if self.eat_word(a::CATCH)? {
            if self.eat(P::LParen)? {
                param = Some(self.binding_pattern()?);
                self.expect(P::RParen)?;
            }
            handler = Some(self.block()?);
        }
        if self.eat_word(a::FINALLY)? {
            finalizer = Some(self.block()?);
        }
        if handler.is_none() && finalizer.is_none() {
            return self.error("Missing catch or finally after try", self.tok.start);
        }
        Ok(Stmt::Try(Box::new(Try { block, param, handler, param_scope: Cell::new(NO_SCOPE), finalizer })))
    }

    fn switch(&mut self) -> R<Stmt> {
        self.advance()?;
        self.expect(P::LParen)?;
        let on = self.expression_in()?;
        self.expect(P::RParen)?;
        self.expect(P::LBrace)?;
        self.labels.switches += 1;
        let mut cases = Vec::new();
        let mut has_default = false;
        while !self.eat(P::RBrace)? {
            let test = if self.eat_word(a::CASE)? {
                Some(self.expression_in()?)
            } else {
                let pos = self.tok.start;
                self.expect_word(a::DEFAULT)?;
                if std::mem::replace(&mut has_default, true) {
                    return self.error("More than one default clause in switch statement", pos);
                }
                None
            };
            self.expect(P::Colon)?;
            let mut body = Vec::new();
            let outer = std::mem::replace(&mut self.no_using, true);
            while !self.is(P::RBrace) && !self.is_word(a::CASE) && !self.is_word(a::DEFAULT) {
                body.push(self.statement_item()?);
            }
            self.no_using = outer;
            body.shrink_to_fit();
            cases.push((test, body));
        }
        self.labels.switches -= 1;
        Ok(Stmt::Switch(Box::new(Switch { on, cases, scope: Cell::new(NO_SCOPE) })))
    }

    fn for_statement(&mut self) -> R<Stmt> {
        self.advance()?;
        let is_await = self.is_word(a::AWAIT) && self.cx.is_async;
        if is_await {
            self.advance()?;
        }
        self.expect(P::LParen)?;
        let start = self.tok.start;
        let kind = if self.is_word(a::VAR) {
            Some(VarKind::Var)
        } else if self.is_word(a::CONST) {
            Some(VarKind::Const)
        } else if self.is_word(a::LET) {
            // `for (let of …)` and `for (let in …)` differ.
            let next = self.peek()?.t.clone();
            let is_name = match next {
                Tok::Ident(a::IN) => false,
                Tok::Ident(a::OF) => true,
                Tok::Ident(w) => !w.is_reserved(),
                Tok::Punct(P::LBracket | P::LBrace) => true,
                _ => false,
            };
            is_name.then_some(VarKind::Let)
        } else if self.is_word(a::USING) && self.peek()?.t == Tok::Ident(a::OF) {
            // `for (using of x)` goes through `x`.
            (self.after_next()?.t == Tok::Punct(P::Assign)).then_some(VarKind::Using)
        } else {
            self.using_kind()?
        };
        let init;
        if let Some(kind) = kind {
            if kind == VarKind::AwaitUsing {
                self.suspend()?;
                self.advance()?;
            }
            self.advance()?;
            self.no_in = true;
            let mut list = self.declarations(kind, true)?;
            self.no_in = false;
            let of = self.is_word(a::OF);
            if (of || self.is_word(a::IN)) && list.len() == 1 {
                let (pat, value) = list.remove(0);
                if !of && matches!(kind, VarKind::Using | VarKind::AwaitUsing) {
                    return self.error("Invalid left-hand side in for-in loop", start);
                }
                let relic = kind == VarKind::Var && !of && !self.cx.strict && matches!(pat, Pat::Ident(..));
                if value.is_some() && !relic {
                    let which = if of { "for-of" } else { "for-in" };
                    return self.error(format!("{which} loop variable declaration may not have an initializer."), start);
                }
                return self.for_each(ForHead::Var(kind, pat, value), of, is_await);
            }
            init = ForInit::Var(kind, list);
        } else if self.is(P::Semi) {
            init = ForInit::None;
        } else {
            let starts_let = self.is_word(a::LET);
            let bare_async = self.is_word(a::ASYNC) && self.peek()?.t == Tok::Ident(a::OF);
            self.no_in = true;
            self.cover = None;
            let first = self.tok.start;
            // Only a left-hand side may precede `in` and `of`.
            let e = if bare_async && is_await {
                self.advance()?;
                Expr::Ident(a::ASYNC, first)
            } else {
                self.assign_cover()?
            };
            let of = self.is_word(a::OF);
            if of || self.is_word(a::IN) {
                self.no_in = false;
                if of && (starts_let || (bare_async && !is_await)) {
                    return self.error("The left-hand side of a for-of loop may not be 'async' or start with 'let'.", start);
                }
                let pat = match e {
                    Expr::Array(_) | Expr::Object(_) => {
                        self.cover = None;
                        self.to_pat(e, false, first)?
                    }
                    e => self.simple_target(e, first, "Invalid left-hand side in for-loop", false)?,
                };
                return self.for_each(ForHead::Pat(pat), of, is_await);
            }
            if let Some((pos, m)) = self.cover {
                return self.error(m, pos);
            }
            let mut list = vec![e];
            while self.eat(P::Comma)? {
                list.push(self.assign()?);
            }
            self.no_in = false;
            init = ForInit::Expr(if list.len() == 1 { list.remove(0) } else { Expr::Seq(list) });
        }
        if is_await {
            return self.unexpected();
        }
        self.expect(P::Semi)?;
        let test = if self.is(P::Semi) { None } else { Some(self.expression()?) };
        self.expect(P::Semi)?;
        let update = if self.is(P::RParen) { None } else { Some(self.expression()?) };
        self.expect(P::RParen)?;
        let body = self.loop_body()?;
        Ok(Stmt::For(Box::new(ForLoop { init, test, update, body: *body, scope: Cell::new(NO_SCOPE) })))
    }

    fn for_each(&mut self, head: ForHead, of: bool, is_await: bool) -> R<Stmt> {
        if is_await && !of {
            return self.unexpected();
        }
        self.advance()?;
        let object = if of { self.assign()? } else { self.expression()? };
        self.expect(P::RParen)?;
        let body = *self.loop_body()?;
        let (scope, head_scope) = (Cell::new(NO_SCOPE), Cell::new(NO_SCOPE));
        Ok(Stmt::ForEach(Box::new(ForEach { head, object, body, of, is_await, scope, head_scope })))
    }

    // ---- modules ------------------------------------------------------

    fn at_top_level(&self) -> bool {
        self.module && !self.cx.in_func && self.depth == 0
    }

    fn module_name(&mut self) -> R<Atom> {
        match self.tok.t {
            Tok::Ident(w) => {
                self.advance()?;
                Ok(w)
            }
            Tok::Str(s) => {
                if self.atoms.get(s).to_string().contains('\u{fffd}') {
                    return self.error("Invalid module export name: contains unpaired surrogate character", self.tok.start);
                }
                self.advance()?;
                Ok(s)
            }
            _ => self.unexpected(),
        }
    }

    /// The specifier and the `type` attribute, which is empty if absent.
    fn module_request(&mut self) -> R<(Atom, Atom)> {
        let Tok::Str(s) = self.tok.t else { return self.unexpected() };
        self.advance()?;
        let mut ty = a::EMPTY;
        let mut seen = Vec::new();
        if self.is_word(a::WITH) {
            self.advance()?;
            self.expect(P::LBrace)?;
            while !self.is(P::RBrace) {
                let pos = self.tok.start;
                let (Tok::Ident(key) | Tok::Str(key)) = self.tok.t else { return self.unexpected() };
                self.advance()?;
                self.expect(P::Colon)?;
                let Tok::Str(value) = self.tok.t else { return self.unexpected() };
                self.advance()?;
                let name = self.atoms.get(key).to_string();
                if seen.contains(&key) {
                    return self.error(format!("Import attributes has a duplicate key '{name}'"), pos);
                }
                if name != "type" {
                    return self.error(format!("Invalid attribute key '{name}'."), pos);
                }
                seen.push(key);
                // Nothing is not the same as no type.
                ty = if self.atoms.get(value).len() == 0 { self.atoms.intern(" ") } else { value };
                if !self.is(P::RBrace) {
                    self.expect(P::Comma)?;
                }
            }
            self.advance()?;
        }
        self.semicolon()?;
        Ok((s, ty))
    }

    fn import(&mut self) -> R<Stmt> {
        let start = self.tok.start;
        if !self.at_top_level() {
            return self.error("Cannot use import statement outside a module", start);
        }
        self.advance()?;
        let mut names = Vec::new();
        if matches!(self.tok.t, Tok::Str(_)) {
            let from = self.module_request()?;
            return Ok(Stmt::Import(Box::new(ImportDecl { from, phase: Phase::Evaluation, names })));
        }
        let mut phase = Phase::Evaluation;
        if self.is_word(a::DEFER) && self.peek()?.t == Tok::Punct(P::Mul) {
            phase = Phase::Defer;
            self.advance()?;
        } else if self.is_word(a::SOURCE) {
            // `source` can also be the name of the import.
            let is_phase = match self.peek()?.t {
                Tok::Ident(a::FROM) => matches!(self.after_next()?.t, Tok::Ident(a::FROM)),
                Tok::Ident(_) => true,
                _ => false,
            };
            if is_phase {
                phase = Phase::Source;
                self.advance()?;
            }
        }
        let mut more = true;
        if matches!(self.tok.t, Tok::Ident(_)) {
            let (local, _) = self.binding_ident()?;
            names.push((a::DEFAULT, local));
            more = phase != Phase::Source && self.eat(P::Comma)?;
        }
        if more && self.eat(P::Mul)? {
            self.expect_word(a::AS)?;
            let (local, _) = self.binding_ident()?;
            names.push((a::STAR, local));
        } else if more {
            self.expect(P::LBrace)?;
            while !self.is(P::RBrace) {
                let t = self.tok.clone();
                let imported = self.module_name()?;
                let local = if self.eat_word(a::AS)? {
                    self.binding_ident()?.0
                } else {
                    let Tok::Ident(w) = t.t else { return self.unexpected() };
                    self.check_binding(w, t.start)?;
                    w
                };
                names.push((imported, local));
                if !self.is(P::RBrace) {
                    self.expect(P::Comma)?;
                }
            }
            self.advance()?;
        }
        self.expect_word(a::FROM)?;
        let from = self.module_request()?;
        Ok(Stmt::Import(Box::new(ImportDecl { from, phase, names })))
    }

    fn export(&mut self) -> R<Stmt> {
        let start = self.tok.start;
        if !self.at_top_level() {
            return self.unexpected();
        }
        self.advance()?;
        let decl = if self.eat(P::Mul)? {
            let name = if self.eat_word(a::AS)? { Some(self.module_name()?) } else { None };
            self.expect_word(a::FROM)?;
            ExportDecl::All(name, self.module_request()?)
        } else if self.eat(P::LBrace)? {
            let mut names = Vec::new();
            let mut local_only = Vec::new();
            while !self.is(P::RBrace) {
                let t = self.tok.clone();
                let local = self.module_name()?;
                let name = if self.eat_word(a::AS)? { self.module_name()? } else { local };
                local_only.push(t);
                names.push((local, name));
                if !self.is(P::RBrace) {
                    self.expect(P::Comma)?;
                }
            }
            self.advance()?;
            if self.eat_word(a::FROM)? {
                ExportDecl::Names(names, Some(self.module_request()?))
            } else {
                for t in local_only {
                    match t.t {
                        Tok::Ident(w) => self.check_ident(w, t.start)?,
                        _ => return self.error("Unexpected string", t.start),
                    }
                }
                self.semicolon()?;
                ExportDecl::Names(names, None)
            }
        } else if self.eat_word(a::DEFAULT)? {
            let at = self.tok.start;
            let is_async = self.is_word(a::ASYNC) && matches!(self.peek()?, Token { t: Tok::Ident(a::FUNCTION), nl: false, .. });
            if is_async || self.is_word(a::FUNCTION) {
                if is_async {
                    self.advance()?;
                }
                self.advance()?;
                let named = {
                    let t = if self.is(P::Mul) { self.peek()?.t.clone() } else { self.tok.t.clone() };
                    matches!(t, Tok::Ident(_))
                };
                let f = if named {
                    self.function_after_keyword(at, is_async, true)?
                } else {
                    let is_generator = self.eat(P::Mul)?;
                    self.function(FuncHead {
                        name: Some(a::STAR_DEFAULT),
                        kind: FuncKind::Normal,
                        is_async,
                        is_generator,
                        self_name: false,
                        start: at,
                    })?
                };
                ExportDecl::DefaultDecl(Box::new(Stmt::Func(f)))
            } else if self.is_word(a::CLASS) {
                let mut c = self.class(false)?;
                if c.name.is_none() {
                    c.name = Some(a::STAR_DEFAULT);
                }
                ExportDecl::DefaultDecl(Box::new(Stmt::Class(Box::new(c))))
            } else {
                let e = self.assign_in()?;
                self.semicolon()?;
                ExportDecl::Default(e)
            }
        } else {
            let ok = [a::VAR, a::CONST, a::CLASS, a::FUNCTION, a::ASYNC, a::LET].iter().any(|&w| self.is_word(w));
            if !ok {
                return self.error(describe(&self.tok, self.atoms, &self.lexer.src), start);
            }
            let s = self.statement_item()?;
            if matches!(s, Stmt::Expr(_)) {
                return self.error("Unexpected token 'export'", start);
            }
            ExportDecl::Decl(Box::new(s))
        };
        Ok(Stmt::Export(Box::new(decl)))
    }
}

/// The names a pattern binds.
pub fn pattern_names(p: &Pat, out: &mut Vec<(Atom, u32)>) {
    match p {
        Pat::Ident(n, pos) => out.push((*n, *pos)),
        Pat::Expr(_) => {}
        Pat::Array(items, rest) => {
            items.iter().flatten().for_each(|e| pattern_names(&e.pat, out));
            rest.iter().for_each(|r| pattern_names(r, out));
        }
        Pat::Object(props, rest) => {
            props.iter().for_each(|(_, e)| pattern_names(&e.pat, out));
            rest.iter().for_each(|r| pattern_names(r, out));
        }
    }
}

fn check_only_bindings(p: &Pat) -> Result<(), ()> {
    match p {
        Pat::Ident(..) => Ok(()),
        Pat::Expr(_) => Err(()),
        Pat::Array(items, rest) => {
            items.iter().flatten().try_for_each(|e| check_only_bindings(&e.pat))?;
            rest.iter().try_for_each(|r| check_only_bindings(r))
        }
        Pat::Object(props, rest) => {
            props.iter().try_for_each(|(_, e)| check_only_bindings(&e.pat))?;
            rest.iter().try_for_each(|r| check_only_bindings(r))
        }
    }
}

fn pat_expr(p: Pat) -> Expr {
    match p {
        Pat::Ident(n, pos) => Expr::Ident(n, pos),
        Pat::Expr(e) => *e,
        // Callers have checked that the target is simple.
        Pat::Array(..) | Pat::Object(..) => Expr::Null,
    }
}
