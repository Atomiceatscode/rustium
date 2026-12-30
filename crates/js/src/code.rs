//! Bytecode for a register machine.
//!
//! A function's registers start with its arguments. The callee sits two below
//! the first argument and `this` one below, so a call needs no copying.

use crate::ast::{Func, FuncKind, Phase, ScopeId};
use crate::atoms::Atom;
use crate::bigint::BigInt;
use crate::regex::Regex;
use crate::scope::ScopeTree;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

/// A register, relative to the frame.
pub type Reg = u16;
pub const NO_REG: Reg = u16::MAX;
/// The cache index of an access that is not cached.
pub const NO_CACHE: u16 = u16::MAX;

/// Operand names: `d` is the destination, `s` a source, `o` an object, `k` a
/// key, `f` the first of the registers that hold function, `this` and
/// arguments, `c` a cache and `to` a jump target.
#[derive(Clone, Copy, Debug)]
pub enum Op {
    Move { d: Reg, s: Reg },
    Undef { d: Reg },
    Null { d: Reg },
    /// The marker of a variable that is not initialised yet.
    Empty { d: Reg },
    Bool { d: Reg, v: bool },
    Int { d: Reg, v: i32 },
    Num { d: Reg, i: u32 },
    Str { d: Reg, a: Atom },
    Big { d: Reg, i: u32 },
    This { d: Reg },
    NewTarget { d: Reg },
    Callee { d: Reg },
    ImportMeta { d: Reg },
    CheckInit { s: Reg, name: Atom },
    ThrowConst { name: Atom },
    ThrowRef,

    PushEnv { n: u16, undef: u16 },
    PopEnv,
    /// Replaces the innermost environment with a copy, for the next iteration.
    CloneEnv,
    GetEnv { d: Reg, depth: u16, i: u16 },
    SetEnv { s: Reg, depth: u16, i: u16 },
    GetEnvChecked { d: Reg, depth: u16, i: u16, name: Atom },
    GetImport { d: Reg, depth: u16, i: u16, name: Atom },
    GetGlobal { d: Reg, c: u16, name: Atom },
    /// Like `GetGlobal`, giving `undefined` for unknown names.
    GetGlobalOr { d: Reg, c: u16, name: Atom },
    SetGlobal { s: Reg, c: u16, name: Atom },
    InitGlobal { s: Reg, name: Atom },
    DeclareGlobals,
    /// Fails if the functions of `eval` code cannot become globals.
    CheckGlobalFuncs,
    DefineGlobalFunc { s: Reg, name: Atom },
    DeleteGlobal { d: Reg, name: Atom },
    /// Declares a variable of sloppy `eval` code, in the environment `depth`
    /// out or globally. `s` is `NO_REG` unless it is a function.
    DeclareEvalVar { s: Reg, depth: u16, name: Atom },
    /// Connects `arguments` with the parameters in the current environment.
    LinkArguments { s: Reg },
    /// The object of the environment `depth` out if it has the name, else
    /// `undefined`.
    DynFind { d: Reg, depth: u16, name: Atom },
    GetDyn { d: Reg, o: Reg, name: Atom },
    SetDyn { o: Reg, s: Reg, name: Atom },
    /// Makes the object of a `with` statement the one searched first.
    PushWith { s: Reg },

    Add { d: Reg, a: Reg, b: Reg },
    /// The same where it is not of numbers. Only machine code is made of this.
    AddAny { d: Reg, a: Reg, b: Reg },
    /// The same for other operators and comparisons.
    BinAny { d: Reg },
    /// A call whose work is done in place. `num` if that gives a number.
    Quick { d: Reg, f: Reg, n: u16, num: bool },
    /// The same for jumps that compare.
    JumpAny { to: u32 },
    Sub { d: Reg, a: Reg, b: Reg },
    Mul { d: Reg, a: Reg, b: Reg },
    Div { d: Reg, a: Reg, b: Reg },
    Mod { d: Reg, a: Reg, b: Reg },
    Exp { d: Reg, a: Reg, b: Reg },
    Shl { d: Reg, a: Reg, b: Reg },
    Shr { d: Reg, a: Reg, b: Reg },
    UShr { d: Reg, a: Reg, b: Reg },
    And { d: Reg, a: Reg, b: Reg },
    Or { d: Reg, a: Reg, b: Reg },
    Xor { d: Reg, a: Reg, b: Reg },
    Lt { d: Reg, a: Reg, b: Reg },
    Gt { d: Reg, a: Reg, b: Reg },
    Le { d: Reg, a: Reg, b: Reg },
    Ge { d: Reg, a: Reg, b: Reg },
    Eq { d: Reg, a: Reg, b: Reg },
    Ne { d: Reg, a: Reg, b: Reg },
    StrictEq { d: Reg, a: Reg, b: Reg },
    StrictNe { d: Reg, a: Reg, b: Reg },
    In { d: Reg, a: Reg, b: Reg },
    InstanceOf { d: Reg, a: Reg, b: Reg },
    AddInt { d: Reg, a: Reg, v: i32 },
    Inc { d: Reg, s: Reg },
    Dec { d: Reg, s: Reg },
    ToNumeric { d: Reg, s: Reg },
    ToStr { d: Reg, s: Reg },
    /// Makes a value ready to become part of a string: objects turn into
    /// something simple, with a hint of `string` if it is in a template.
    ToPart { s: Reg, template: bool },
    /// A string of the texts `joins[i]` with the values of the registers from
    /// `f` on between them.
    Join { d: Reg, i: u32, f: Reg },
    ToKey { d: Reg, s: Reg },
    Neg { d: Reg, s: Reg },
    Plus { d: Reg, s: Reg },
    Not { d: Reg, s: Reg },
    BitNot { d: Reg, s: Reg },
    TypeOf { d: Reg, s: Reg },
    /// Whether `typeof` gives a certain name, or anything else.
    TypeIs { d: Reg, s: Reg, t: Type, not: bool },

    Jump { to: u32 },
    /// A backward jump, where the collector may run.
    Loop { to: u32 },
    JTrue { s: Reg, to: u32 },
    JFalse { s: Reg, to: u32 },
    JNullish { s: Reg, to: u32 },
    JNotNullish { s: Reg, to: u32 },
    JUndef { s: Reg, to: u32 },
    JNotUndef { s: Reg, to: u32 },
    /// Jumps unless `s` is the number `v`.
    JNotInt { s: Reg, v: u16, to: u32 },
    JLt { a: Reg, b: Reg, to: u32 },
    JNotLt { a: Reg, b: Reg, to: u32 },
    JLe { a: Reg, b: Reg, to: u32 },
    JNotLe { a: Reg, b: Reg, to: u32 },
    JGt { a: Reg, b: Reg, to: u32 },
    JNotGt { a: Reg, b: Reg, to: u32 },
    JGe { a: Reg, b: Reg, to: u32 },
    JNotGe { a: Reg, b: Reg, to: u32 },
    JStrictEq { a: Reg, b: Reg, to: u32 },
    JStrictNe { a: Reg, b: Reg, to: u32 },

    GetProp { d: Reg, o: Reg, c: u16, name: Atom },
    SetProp { o: Reg, s: Reg, c: u16, name: Atom },
    GetElem { d: Reg, o: Reg, k: Reg },
    SetElem { o: Reg, k: Reg, s: Reg },
    DeleteProp { d: Reg, o: Reg, name: Atom },
    DeleteElem { d: Reg, o: Reg, k: Reg },
    /// `this` is in the register after the key.
    SuperGet { d: Reg, k: Reg },
    SuperSet { k: Reg, s: Reg },
    GetPrivate { d: Reg, o: Reg, k: Reg },
    SetPrivate { o: Reg, k: Reg, s: Reg },
    HasPrivate { d: Reg, o: Reg, k: Reg },
    /// Adds a private field, or a method if `method`.
    DefinePrivate { o: Reg, k: Reg, s: Reg, method: bool },
    DefinePrivateAccessor { o: Reg, k: Reg, s: Reg, setter: bool },
    NewPrivate { d: Reg, name: Atom },

    Object { d: Reg },
    Array { d: Reg, n: u32 },
    /// An array of what is in some registers.
    ArrayOf { d: Reg, s: Reg, n: u16 },
    Push { o: Reg, s: Reg },
    PushHole { o: Reg },
    /// Appends everything an iterable yields.
    Spread { o: Reg, s: Reg },
    InitProp { o: Reg, s: Reg, c: u16, name: Atom },
    InitElem { o: Reg, k: Reg, s: Reg },
    /// A method or accessor. `kind` is 0 for methods, 1 for getters, 2 for
    /// setters, plus 4 if enumerable.
    DefineMethod { o: Reg, k: Reg, s: Reg, kind: u8 },
    SetProto { o: Reg, s: Reg },
    CopyProps { o: Reg, s: Reg },
    /// The rest of an object pattern, without the `n` keys starting at `k`.
    RestProps { d: Reg, s: Reg, k: Reg, n: u16 },
    CheckObject { s: Reg },
    /// Fails for `undefined` and `null`, reporting the key `k` if given.
    CheckObjectCoercible { s: Reg, k: Reg },
    /// Fails if `super` was called before.
    CheckUninit { s: Reg },
    Closure { d: Reg, i: u32 },
    /// Names a function after a key; `prefix` is 1 for `get`, 2 for `set`. If it
    /// is 3, `k` is a function whose name is taken over.
    SetName { f: Reg, k: Reg, prefix: u8 },
    SetHome { f: Reg, o: Reg },
    /// Creates the constructor in `d` and the prototype in the next register.
    /// `s` is the parent class or `NO_REG`.
    Class { d: Reg, s: Reg, i: u32 },
    /// Records an instance field: a key, and an initialiser or `NO_REG`.
    AddField { o: Reg, k: Reg, s: Reg },
    /// Records a private method or accessor for instances.
    AddPrivateMethod { o: Reg, k: Reg, s: Reg, kind: u8 },
    /// Runs the field initialisers of the class `f` on `o`.
    InitFields { f: Reg, o: Reg },
    Regex { d: Reg, i: u32 },
    Template { d: Reg, i: u32 },

    Call { d: Reg, f: Reg, n: u16 },
    CallSpread { d: Reg, f: Reg },
    New { d: Reg, f: Reg, n: u16 },
    NewSpread { d: Reg, f: Reg },
    /// `f` holds the active constructor, then `new.target`, then arguments.
    Super { d: Reg, f: Reg, n: u16 },
    SuperSpread { d: Reg, f: Reg },
    CallEval { d: Reg, f: Reg, n: u16, scope: ScopeId },
    Import { d: Reg, s: Reg, options: Reg, phase: Phase },

    /// An empty list of resources for a block with `using`.
    Disposer { d: Reg },
    Use { s: Reg, v: Reg, is_async: bool },
    /// Disposes of resources. `k` says 1 if there is an error, which is in the
    /// next register. Jumps when done; else `d` has to be awaited.
    Dispose { s: Reg, k: Reg, d: Reg, to: u32 },
    /// Adds an error to that in `k`.
    Suppress { k: Reg, e: Reg },
    /// Checks what a derived constructor returns.
    CheckReturn { s: Reg, this: Reg },

    /// Fills three registers: iterator, `next` method, and unused.
    /// Starts an iteration. `full` rules out shortcuts for arrays.
    Iter { d: Reg, s: Reg, is_async: bool, full: bool },
    /// Calls `next`. On completion marks the iterator as finished and jumps.
    IterNext { it: Reg, d: Reg, to: u32 },
    /// Reads the first elements of a plain array, or jumps if it has to be
    /// walked in the usual way.
    Unpack { s: Reg, d: Reg, n: u8, to: u32 },
    /// Calls `next` and leaves the result object, for `for await`.
    IterCall { it: Reg, d: Reg },
    /// Unpacks a result object, jumping if it says `done`.
    IterResult { it: Reg, d: Reg, to: u32 },
    /// Calls `return` unless the iterator is finished.
    IterClose { it: Reg },
    /// The same while an exception is on its way, hiding further ones.
    IterAbort { it: Reg },
    /// Calls `return` and leaves its result, or `undefined` without one.
    IterReturn { it: Reg, d: Reg, silent: bool },
    /// Collects the remaining values into an array.
    IterRest { it: Reg, d: Reg },
    ForIn { d: Reg, s: Reg },
    ForInNext { it: Reg, d: Reg, to: u32 },

    /// Until `EndTry`, exceptions land in `d` and continue at `to`.
    Try { d: Reg, to: u32 },
    EndTry,
    Throw { s: Reg },
    ThrowType { message: Atom },
    Return { s: Reg },

    /// Ends the part of a generator that runs when it is called.
    StartGenerator,
    /// Suspends. Afterwards `d` holds what was sent and the next register 2 if
    /// the generator is to return, else 0.
    Yield { d: Reg, s: Reg },
    /// The same inside `yield*`: the next register can also be 1 for `throw`,
    /// and a result object is passed on as it is.
    YieldRaw { d: Reg, s: Reg },
    Await { d: Reg, s: Reg },
    /// Forwards what was received (`r`, then its mode) to an inner iterator.
    /// The mode becomes 3 if the generator should return at once.
    Delegate { it: Reg, r: Reg, d: Reg, is_async: bool },
    Debugger,
}

/// Remembers where a property was found last time.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Cache {
    /// Shape of the receiver, or 0 if empty.
    pub shape: u32,
    /// Object that has the property, or `u32::MAX` for the receiver.
    pub holder: u32,
    pub slot: u32,
    /// For properties of prototypes, the state of all prototypes at the time.
    /// For additions, the shape that the object changes to.
    pub epoch: u32,
}

pub struct Source {
    pub text: Rc<str>,
    pub url: String,
    /// What imports are relative to; the URL, or that of the script which
    /// passed this text to `eval`.
    pub base: String,
    /// What the host wants to know about code that begins requests; code from
    /// `eval` has that of the script which made it.
    pub host: Option<Rc<dyn std::any::Any>>,
    pub first_line: u32,
    /// Where lines start, found when first needed.
    pub lines: OnceCell<Vec<u32>>,
    /// How many characters there are before each `PIECE` bytes. The lines of
    /// many scripts are very long.
    pub before: OnceCell<Vec<u32>>,
}

/// See `Source::before`.
const PIECE: usize = 1024;

impl Source {
    /// The number of characters before a position.
    fn characters(&self, at: usize) -> u32 {
        // Continuation bytes do not start a character.
        let count = |b: &[u8]| b.iter().filter(|&&b| b & 0xc0 != 0x80).count() as u32;
        let text = self.text.as_bytes();
        let before = self.before.get_or_init(|| {
            let mut n = 0;
            let add = |piece| {
                let before = n;
                n += count(piece);
                before
            };
            text.chunks(PIECE).map(add).collect()
        });
        let at = at.min(text.len());
        let piece = (at / PIECE).min(before.len().saturating_sub(1));
        before.get(piece).map_or(0, |n| n + count(&text[piece * PIECE..at]))
    }
    /// Whether the code is part of the browser and not to be seen by pages.
    pub fn is_internal(&self) -> bool {
        self.url.starts_with("internal:")
    }

    /// Line and column of a position, both counted from 1.
    pub fn line_column(&self, pos: u32) -> (u32, u32) {
        let lines = self.lines.get_or_init(|| {
            let after = |(i, b)| (b == b'\n').then_some(i as u32 + 1);
            std::iter::once(0).chain(self.text.bytes().enumerate().filter_map(after)).collect()
        });
        let line = lines.partition_point(|&l| l <= pos).max(1) - 1;
        let column = if pos as usize <= self.text.len() { self.characters(pos as usize) - self.characters(lines[line] as usize) } else { 0 };
        (self.first_line + line as u32, column + 1)
    }
}

/// What all functions of one script have in common.
pub struct Unit {
    pub tree: Rc<ScopeTree>,
    pub source: Rc<Source>,
    /// The module's number, if it is one.
    pub module: Option<u32>,
}

pub struct TemplateParts {
    pub cooked: Vec<Option<Atom>>,
    pub raw: Vec<Atom>,
    /// The object created on first use.
    pub object: Cell<Option<u32>>,
}

pub struct RegexSource {
    pub body: Atom,
    pub flags: Atom,
    pub compiled: OnceCell<Rc<Regex>>,
}

pub struct ClassInfo {
    pub name: Atom,
    pub constructor: Option<Rc<Func>>,
    pub start: u32,
    pub end: u32,
}

/// The names a script adds to the global scope.
#[derive(Default)]
pub struct Globals {
    pub vars: Vec<Atom>,
    pub functions: Vec<Atom>,
    /// Lexical names; true for constants.
    pub lexical: Vec<(Atom, bool)>,
}

pub struct Code {
    pub ops: Vec<Op>,
    pub nums: Vec<f64>,
    pub bigs: Vec<Rc<BigInt>>,
    /// Inner functions and the names they get from their context.
    pub funcs: Vec<(Rc<Func>, Atom)>,
    pub classes: Vec<ClassInfo>,
    pub templates: Vec<TemplateParts>,
    pub joins: Vec<Box<[Atom]>>,
    pub regexes: Vec<RegexSource>,
    pub caches: Vec<Cell<Cache>>,
    /// Source positions of instructions that can fail, in order.
    pub positions: Vec<(u32, u32)>,
    pub globals: Globals,
    pub nregs: u16,
    pub nparams: u16,
    pub strict: bool,
    pub is_async: bool,
    pub is_generator: bool,
    pub kind: FuncKind,
    /// Registers that receive the rest parameter and `arguments`.
    pub rest: Option<Reg>,
    pub arguments: Option<Reg>,
    /// Environment slots of the parameters that `arguments` is linked to.
    pub mapped: Option<Vec<u16>>,
    pub unit: Rc<Unit>,
    pub heat: crate::jit::Heat,
}

impl Code {
    pub fn position(&self, pc: usize) -> Option<u32> {
        let i = self.positions.partition_point(|p| p.0 as usize <= pc);
        self.positions.get(i.checked_sub(1)?).map(|p| p.1)
    }
}

const _: () = assert!(std::mem::size_of::<Op>() <= 12);

/// What `typeof` tells apart.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Type {
    Undefined,
    Object,
    Function,
    Boolean,
    Number,
    String,
    Symbol,
    BigInt,
}

impl Type {
    pub fn named(name: Atom) -> Option<Type> {
        use crate::atoms as a;
        Some(match name {
            a::UNDEFINED => Type::Undefined,
            a::OBJECT => Type::Object,
            a::FUNCTION => Type::Function,
            a::BOOLEAN => Type::Boolean,
            a::NUMBER => Type::Number,
            a::STRING => Type::String,
            a::SYMBOL => Type::Symbol,
            a::BIGINT => Type::BigInt,
            _ => return None,
        })
    }
}
