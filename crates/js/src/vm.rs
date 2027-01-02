//! The state of a JavaScript world: calls, errors, promises and jobs.

use std::sync::Arc;
use std::time::Instant;
use crate::interp::Ran;
use crate::ast::{Expr, Func, FuncKind, ScopeId, Stmt, NO_SCOPE};
use crate::atoms::{self as a, Atom};
use crate::code::{Code, Source, Unit, NO_REG};
use crate::compiler::{compile, Part};
use crate::heap::*;
use crate::lexer::SyntaxError;
use crate::module::Module;
use crate::object::Prop;
use crate::parser::{parse_body, parse_function, parse_program, Context};
use crate::regex::Regex;
use crate::scope::{analyze, number_scopes, Bind, ScopeKind, ScopeTree};
use crate::string::{FastMap, Str};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// The error is the value that was thrown. `Value::Empty` cannot be caught;
/// it stops everything.
pub type Res<T = Value> = Result<T, Value>;

macro_rules! intrinsics {
    ($($name:ident),* $(,)?) => {
        /// Objects that every program starts with; prototypes unless their
        /// names say otherwise.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum P { $($name),* }
        const INTRINSICS: usize = [$(P::$name),*].len();
    };
}
intrinsics! {
    Object, Function, Array, String, Number, Boolean, Symbol, BigInt,
    Error, TypeError, RangeError, SyntaxError, ReferenceError, EvalError, UriError, AggregateError, SuppressedError,
    Iterator, ArrayIterator, StringIterator, MapIterator, SetIterator, RegExpStringIterator, IteratorHelper,
    WrapIterator, AsyncIterator, AsyncFromSyncIterator, Generator, GeneratorFunction, AsyncGenerator,
    AsyncGeneratorFunction, AsyncFunction, Promise, RegExp, Date, Map, Set, WeakMap, WeakSet, WeakRef,
    FinalizationRegistry, ArrayBuffer, SharedArrayBuffer, DataView, TypedArray,
    Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float16Array,
    Float32Array, Float64Array, BigInt64Array, BigUint64Array, IntlNumberFormat, IntlDateTimeFormat, IntlCollator,
    IntlPluralRules, IntlListFormat, IntlRelativeTimeFormat, IntlSegmenter, IntlDisplayNames, IntlLocale, IntlDurationFormat, Arguments,
    TemporalInstant, TemporalZonedDateTime, TemporalPlainDateTime, TemporalPlainDate, TemporalPlainTime,
    TemporalPlainYearMonth, TemporalPlainMonthDay, TemporalDuration,
    // Functions.
    PromiseCtor, ArrayCtor, RegExpCtor, SymbolCtor, ArrayBufferCtor, TypedArrayCtor, Eval, ArrayValues, ArrayIteratorNext,
    GeneratorNext, PromiseThen, PromiseResolve, FunctionHasInstance, ThrowTypeError, StrictCallee, RegExpExec, ObjectToString,
    MapIteratorNext, SetIteratorNext,
    CompileError, LinkError, RuntimeError, SuspendError, WasmSuspending, WasmModule, WasmInstance, WasmMemory, WasmTable, WasmGlobal, WasmTag, WasmException, WasmJsTag,
    DisposableStack, AsyncDisposableStack,
}

macro_rules! symbols {
    ($($name:ident $text:expr),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum SymIndex { $($name),* }
        $(pub const $name: SymId = SymId(SymIndex::$name as u32);)*
        pub const SYMBOLS: &[(SymId, &str)] = &[$(($name, $text)),*];
    };
}
symbols! {
    SYM_ITERATOR "iterator", SYM_ASYNC_ITERATOR "asyncIterator", SYM_HAS_INSTANCE "hasInstance",
    SYM_TO_PRIMITIVE "toPrimitive", SYM_TO_STRING_TAG "toStringTag", SYM_SPECIES "species",
    SYM_IS_CONCAT_SPREADABLE "isConcatSpreadable", SYM_UNSCOPABLES "unscopables", SYM_MATCH "match",
    SYM_MATCH_ALL "matchAll", SYM_REPLACE "replace", SYM_SEARCH "search", SYM_SPLIT "split",
    SYM_DISPOSE "dispose", SYM_ASYNC_DISPOSE "asyncDispose",
}

pub struct Frame {
    pub code: Rc<Code>,
    /// The instruction to continue with, while another frame is running.
    pub pc: usize,
    /// The first argument.
    pub base: usize,
    pub env: EnvId,
    pub func: ObjId,
    pub new_target: Value,
    /// How many handlers belong to outer frames.
    pub tries: usize,
    pub coroutine: Option<ObjId>,
    /// What an async function has returned.
    pub promise: Option<ObjId>,
    /// Where the caller wants the result.
    pub ret: u16,
    /// Called from native code, which gets the result.
    pub entry: bool,
    pub construct: bool,
    /// Nothing has to be done at the end but to pass on the value.
    pub plain: bool,
    /// Where the machine code that called goes on, or 0.
    pub back: usize,
}

pub enum Job {
    React(Reaction, PromiseState, Value),
    /// Calls the `then` method of a thenable to settle a promise.
    Thenable { promise: ObjId, thenable: ObjId, then: Value },
    Call(Value, Vec<Value>),
}

/// What the embedder adds.
#[derive(Clone, Copy, Default)]
pub struct Hooks {
    /// Loads a module for `import()`: referrer, specifier, options and the
    /// promise to settle.
    pub import: Option<fn(&mut Vm, Option<u32>, Str, Str, ObjId)>,
    /// Decides about what `eval` (true) or a constructor of functions was
    /// given, whose text comes after. Throws, gives other text to run, or
    /// `None` to go on. For values that are no text, `None` ends it.
    pub code: Option<fn(&mut Vm, &[Value], &str, bool) -> Res<Option<String>>>,
    /// The text of an object that stands for code.
    pub code_text: Option<fn(&mut Vm, Value) -> Option<String>>,
    /// Makes the value of a property that the embedder has only announced.
    pub materialize: Option<fn(&mut Vm, ObjId, PropKey) -> Value>,
    /// Completes `import.meta`.
    pub import_meta: Option<fn(&mut Vm, u32, ObjId)>,
    pub get_own: Option<fn(&mut Vm, ObjId, PropKey) -> Res<Option<Prop>>>,
    pub set: Option<fn(&mut Vm, ObjId, PropKey, Value) -> Res<Option<bool>>>,
    pub define: Option<fn(&mut Vm, ObjId, PropKey, &crate::object::Desc) -> Res<Option<bool>>>,
    /// Whether a host object belongs to others, who only show a few of its
    /// properties and not even its prototype.
    pub foreign: Option<fn(&Vm, ObjId) -> bool>,
    /// What to throw when an object of others has no getter.
    pub denied: Option<fn(&mut Vm) -> Value>,
    pub delete: Option<fn(&mut Vm, ObjId, PropKey) -> Res<Option<bool>>>,
    pub own_keys: Option<fn(&mut Vm, ObjId) -> Res<Vec<PropKey>>>,
    /// Finds global names that no variable has, such as element ids.
    pub global: Option<fn(&mut Vm, Atom) -> Option<Value>>,
    /// Adds the values that the embedder keeps alive for a realm.
    pub trace: Option<fn(&Vm, u32, &mut Vec<Value>)>,
    /// Adds objects that lead to a retired realm in ways the heap can't see.
    pub probes: Option<fn(&Vm, u32, &mut Vec<ObjId>)>,
    /// Called after a collection, with the realms that are gone.
    pub swept: Option<fn(&mut Vm, &[u32])>,
    /// Whether WebAssembly may be compiled. Gives why not.
    pub wasm: Option<fn(&mut Vm) -> Option<String>>,
    /// Called now and then by long running code. False stops it.
    pub tick: Option<fn(&mut Vm) -> bool>,
    /// The realm that a native function should run in because of its `this`,
    /// if that isn't its own.
    pub realm_of: Option<fn(&Vm, Value) -> Option<u32>>,
    /// Called after going from one realm, whose number it gets, to another.
    pub switched: Option<fn(&mut Vm, u32)>,
}

/// An `Atomics.waitAsync` that goes on.
pub(crate) struct AsyncWait {
    pub waiter: Arc<crate::shared::Waiter>,
    pub promise: ObjId,
    pub until: Option<Instant>,
    pub realm: u32,
    /// Keeps the address from being given to others.
    pub _block: Option<Arc<crate::shared::Block>>,
}
impl Drop for AsyncWait {
    fn drop(&mut self) {
        self.waiter.give_up();
    }
}

/// The registers of all frames.
///
/// It is accessed through a raw pointer so that the run loop can keep one into
/// it while other code uses `&mut Vm`.
pub(crate) struct Stack(pub std::ptr::NonNull<Value>);

impl Stack {
    fn new() -> Stack {
        // Memory only gets used where something is written. Each frame fills in
        // its own part.
        // SAFETY: zeros are `Value::Empty`.
        let all: Box<[Value]> = unsafe { Box::new_zeroed_slice(STACK).assume_init() };
        Stack(std::ptr::NonNull::from(Box::leak(all)).cast())
    }
}
impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: `new` got it from a box of this size.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.0.as_ptr(), STACK)) });
    }
}
impl std::ops::Index<usize> for Stack {
    type Output = Value;
    #[inline(always)]
    fn index(&self, i: usize) -> &Value {
        assert!(i < STACK);
        // SAFETY: in bounds, and values are always initialised.
        unsafe { &*self.0.as_ptr().add(i) }
    }
}
impl std::ops::IndexMut<usize> for Stack {
    #[inline(always)]
    fn index_mut(&mut self, i: usize) -> &mut Value {
        assert!(i < STACK);
        // SAFETY: as above.
        unsafe { &mut *self.0.as_ptr().add(i) }
    }
}
impl std::ops::Index<std::ops::Range<usize>> for Stack {
    type Output = [Value];
    fn index(&self, r: std::ops::Range<usize>) -> &[Value] {
        assert!(r.start <= r.end && r.end <= STACK);
        // SAFETY: in bounds, and values are always initialised.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().add(r.start), r.end - r.start) }
    }
}
impl std::ops::IndexMut<std::ops::Range<usize>> for Stack {
    fn index_mut(&mut self, r: std::ops::Range<usize>) -> &mut [Value] {
        assert!(r.start <= r.end && r.end <= STACK);
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts_mut(self.0.as_ptr().add(r.start), r.end - r.start) }
    }
}

pub(crate) const STACK: usize = 1 << 19;
pub(crate) const MAX_FRAMES: usize = 10_000;
pub const TICKS: u32 = 20_000;

/// A set of global objects, of the page or of a frame in it.
///
/// That of the running code is in the fields of the same names of [`Vm`]. The
/// others are kept here.
pub struct Realm {
    pub(crate) intrinsics: Vec<ObjId>,
    pub global: ObjId,
    pub global_this: ObjId,
    lexical_index: FastMap<Atom, u32>,
    lexicals: Vec<(Value, bool)>,
    constants: Vec<(Atom, u32)>,
    object_shape: ShapeId,
    array_shape: ShapeId,
    fn_shapes: [ShapeId; 4],
    immutable_proto: Option<ObjId>,
    pub undefined_like: Option<ObjId>,
    typed_ctors: Vec<ObjId>,
    last_match: Option<(Str, crate::regex::Caps)>,
    regexp_proto_shape: ShapeId,
    pub host: Option<Box<dyn std::any::Any>>,
    permanent: Vec<Value>,
    /// Goes when nothing refers to it anymore.
    retired: bool,
}

pub struct Vm {
    pub heap: Heap,
    /// The registers of all frames. Never reallocated, so that running code
    /// can keep pointers into it.
    pub(crate) stack: Stack,
    /// The first unused register.
    pub(crate) top: usize,
    pub(crate) frames: Vec<Frame>,
    pub(crate) tries: Vec<TryEntry>,
    /// The instruction being executed.
    pub(crate) pc: usize,
    /// The current realm.
    pub realm: u32,
    /// Scripts of the program itself, by where their text is.
    /// The private names of internal code, by where they are.
    pub(crate) private: HashMap<(usize, usize, usize, Atom), SymId>,
    /// When unused syntax trees were last freed.
    trimmed: std::time::Instant,
    internal: FastMap<usize, (Rc<Func>, Rc<Unit>, Rc<Code>)>,
    /// All realms if there are several. The current one's place holds nothing
    /// of value.
    pub parked: Vec<Realm>,
    /// The realm of the code that called into the current one.
    pub caller: u32,
    pub(crate) intrinsics: Vec<ObjId>,
    pub global: ObjId,
    /// The value of `this` at the top level.
    pub global_this: ObjId,
    /// Script-level `let`, `const` and `class` variables.
    pub(crate) lexical_index: FastMap<Atom, u32>,
    pub(crate) lexicals: Vec<(Value, bool)>,
    /// Properties of the global object that always have the same value, though
    /// they have getters, and where in `lexicals` that is.
    pub(crate) constants: Vec<(Atom, u32)>,
    pub(crate) object_shape: ShapeId,
    /// What `arguments` looks like in functions that are not strict, by realm.
    pub(crate) arguments_shape: (u32, ShapeId),
    /// The same for functions in strict mode.
    pub(crate) strict_shape: (u32, ShapeId),
    /// The shape of what `exec` gives, in the realm it was made for.
    pub(crate) match_shape: (u32, ShapeId),
    pub(crate) array_shape: ShapeId,
    pub(crate) fn_shapes: [ShapeId; 4],
    /// Some prototype has elements, so holes are not simply undefined.
    pub(crate) indexed_protos: bool,
    /// The epoch, `Array.prototype`, and where it and the prototype of its
    /// iterators keep the methods that iterate.
    pub(crate) iteration: std::cell::Cell<(u32, ObjId, usize, usize)>,
    /// See `Vm::phase_key`.
    pub(crate) phase_name: Option<SymId>,
    pub(crate) immutable_proto: Option<ObjId>,
    /// Whether a class of the embedder is another one or below it.
    pub is_class: fn(u32, u32) -> bool,
    /// `document.all`.
    pub undefined_like: Option<ObjId>,
    /// While a native function runs: itself and its `new.target`.
    pub callee: ObjId,
    pub new_target: Value,
    /// Objects that are never collected.
    pub permanent: Vec<Value>,
    /// Realms that native code goes back to.
    pub held: Vec<u32>,
    /// Objects the embedder holds, by handle.
    pub handles: Vec<Option<Value>>,
    free_handles: Vec<u32>,
    pub jobs: VecDeque<Job>,
    /// Promises that were rejected without anyone listening.
    pub unhandled: Vec<ObjId>,
    /// Errors that jobs could not hand to anyone.
    pub uncaught: Vec<Value>,
    pub symbol_registry: FastMap<Str, SymId>,
    pub modules: Vec<Module>,
    /// Constructors of typed arrays, in the order of their types.
    pub(crate) typed_ctors: Vec<ObjId>,
    /// Arrays whose `join` is running, to stop at cycles.
    pub(crate) joining: Vec<ObjId>,
    /// The string and groups of the last match, for `RegExp.$1`.
    pub(crate) last_match: Option<(Str, crate::regex::Caps)>,
    /// What `RegExp.prototype` looks like if nobody has changed it.
    pub(crate) regexp_proto_shape: ShapeId,
    pub(crate) regex_cache: FastMap<(Str, Str), Rc<Regex>>,
    pub hooks: Hooks,
    /// Whether this thread may stand still in `Atomics.wait`.
    pub can_block: bool,
    /// Makes the embedder call `settle_waits` soon, from any thread.
    pub wake: Option<crate::shared::Wake>,
    pub(crate) waits: Vec<AsyncWait>,
    pub(crate) wasm: crate::wasm::State,
    /// Belongs to the embedder.
    pub host: Option<Box<dyn std::any::Any>>,
    pub(crate) ticks: u32,
    /// Every call counts as a tick, for a look at where scripts are.
    pub sampling: bool,
    /// Where compiled functions are.
    pub(crate) machine_code: crate::jit::Pool,
    pub(crate) bridge: Option<crate::jit::Bridge>,
    /// Native recursion must not go below this address.
    stack_limit: usize,
    pub(crate) empty_func: Rc<Func>,
    pub random: [u64; 2],
    /// Collect at every opportunity, to find mistakes.
    pub stress: bool,
    /// Counts collections.
    turns: u32,
    /// Function calls with this many frames get a stack trace.
    pub trace_limit: usize,
}

impl Vm {
    pub fn new() -> Vm {
        let mut heap = Heap::default();
        // Must be shape 1, see `Vm::accessor`.
        let null = heap.shapes.root(None);
        assert_eq!(null, ShapeId(1));
        for (_, text) in SYMBOLS {
            heap.new_symbol(Some(format!("Symbol.{text}").as_str().into()), false);
        }
        let object = heap.new_obj(null, Kind::Ordinary);
        let func = Rc::new(empty_program(Vec::new()));
        let mut vm = Vm {
            heap,
            stack: Stack::new(),
            top: 0,
            frames: Vec::new(),
            tries: Vec::new(),
            pc: 0,
            realm: 0,
            private: HashMap::new(),
            trimmed: std::time::Instant::now(),
            internal: FastMap::default(),
            parked: Vec::new(),
            caller: 0,
            intrinsics: vec![object; INTRINSICS],
            global: object,
            global_this: object,
            lexical_index: FastMap::default(),
            lexicals: Vec::new(),
            constants: Vec::new(),
            arguments_shape: (u32::MAX, null),
            strict_shape: (u32::MAX, null),
            match_shape: (u32::MAX, null),
            object_shape: null,
            array_shape: null,
            fn_shapes: [null; 4],
            indexed_protos: false,
            iteration: std::cell::Cell::new((0, ObjId(0), 0, 0)),
            phase_name: None,
            immutable_proto: Some(object),
            is_class: |_, _| false,
            undefined_like: None,
            callee: object,
            new_target: Value::Undefined,
            permanent: Vec::new(),
            held: Vec::new(),
            handles: Vec::new(),
            free_handles: Vec::new(),
            jobs: VecDeque::new(),
            unhandled: Vec::new(),
            uncaught: Vec::new(),
            symbol_registry: FastMap::default(),
            modules: Vec::new(),
            typed_ctors: Vec::new(),
            joining: Vec::new(),
            last_match: None,
            regexp_proto_shape: null,
            regex_cache: FastMap::default(),
            hooks: Hooks::default(),
            can_block: true,
            wake: None,
            waits: Vec::new(),
            wasm: Default::default(),
            host: None,
            ticks: TICKS,
            sampling: false,
            machine_code: Default::default(),
            bridge: None,
            stack_limit: 0,
            empty_func: func,
            random: seed(),
            stress: false,
            turns: 0,
            trace_limit: 10,
        };
        vm.set_stack_size(700 << 10);
        crate::builtins::install(&mut vm);
        vm.heap.temps.clear();
        vm.heap.allocated = 0;
        vm
    }

    /// Tells how much of the native stack may be used from here on.
    pub fn set_stack_size(&mut self, bytes: usize) {
        self.stack_limit = stack_address().saturating_sub(bytes);
    }
    pub(crate) fn check_stack(&mut self) -> Res<()> {
        if stack_address() < self.stack_limit {
            return Err(self.stack_overflow());
        }
        Ok(())
    }
    pub(crate) fn stack_overflow(&mut self) -> Value {
        self.range_error("Maximum call stack size exceeded")
    }

    // ---- realms -------------------------------------------------------

    /// Makes a realm with fresh globals. The current one stays the same.
    pub fn new_realm(&mut self, host: Option<Box<dyn std::any::Any>>) -> u32 {
        let null = ShapeId(1);
        let object = self.heap.new_obj(null, Kind::Ordinary);
        let new = |host| Realm {
            intrinsics: vec![object; INTRINSICS],
            global: object,
            global_this: object,
            lexical_index: FastMap::default(),
            lexicals: Vec::new(),
            constants: Vec::new(),
            object_shape: null,
            array_shape: null,
            fn_shapes: [null; 4],
            immutable_proto: Some(object),
            undefined_like: None,
            typed_ctors: Vec::new(),
            last_match: None,
            regexp_proto_shape: null,
            host,
            permanent: Vec::new(),
            retired: false,
        };
        if self.parked.is_empty() {
            self.parked.push(new(None));
        }
        self.parked.push(new(host));
        let id = self.parked.len() as u32 - 1;
        let (before, mark) = (self.switch(id), self.mark());
        crate::builtins::install(self);
        self.release(mark);
        self.switch(before);
        id
    }

    /// Makes another realm the current one, and returns which one was.
    pub fn switch(&mut self, to: u32) -> u32 {
        let from = self.realm;
        if to != from {
            self.swap_with(from);
            self.swap_with(to);
            self.realm = to;
            self.caller = to;
            if let Some(f) = self.hooks.switched {
                f(self, from);
            }
        }
        from
    }
    fn swap_with(&mut self, i: u32) {
        use std::mem::swap;
        let r = &mut self.parked[i as usize];
        swap(&mut r.intrinsics, &mut self.intrinsics);
        swap(&mut r.global, &mut self.global);
        swap(&mut r.global_this, &mut self.global_this);
        swap(&mut r.lexical_index, &mut self.lexical_index);
        swap(&mut r.lexicals, &mut self.lexicals);
        swap(&mut r.constants, &mut self.constants);
        swap(&mut r.object_shape, &mut self.object_shape);
        swap(&mut r.array_shape, &mut self.array_shape);
        swap(&mut r.fn_shapes, &mut self.fn_shapes);
        swap(&mut r.immutable_proto, &mut self.immutable_proto);
        swap(&mut r.undefined_like, &mut self.undefined_like);
        swap(&mut r.typed_ctors, &mut self.typed_ctors);
        swap(&mut r.last_match, &mut self.last_match);
        swap(&mut r.regexp_proto_shape, &mut self.regexp_proto_shape);
        swap(&mut r.host, &mut self.host);
        swap(&mut r.permanent, &mut self.permanent);
    }
    /// Lets a realm go as soon as nothing refers to it.
    pub fn retire(&mut self, realm: u32) {
        if let Some(r) = self.parked.get_mut(realm as usize).filter(|_| realm != 0) {
            r.retired = true;
            // What the embedder has for it isn't counted otherwise.
            self.heap.allocated += 4 << 20;
        }
    }

    /// The realm to run a function in, if it is not the current one.
    fn other_realm(&self, f: ObjId, this: Value) -> Option<u32> {
        let r = match &self.heap[f].kind {
            Kind::Native(n) => self.hooks.realm_of.and_then(|h| h(self, this)).unwrap_or(n.realm),
            Kind::Closure(c) => c.realm,
            _ => return None,
        };
        (r != self.realm).then_some(r)
    }
    /// Whether a native function runs in the realm of its caller.
    #[inline]
    pub(crate) fn is_local(&self, id: ObjId, native: &NativeFn, this: Value) -> bool {
        self.parked.is_empty()
            || native.realm == self.realm
                && match this {
                    Value::Obj(o) if matches!(self.heap.objs[o.i()].kind, Kind::Host(_) | Kind::Platform(_)) => self.other_realm(id, this).is_none(),
                    _ => true,
                }
    }
    /// The realm of the script that is running, whatever it has called.
    pub fn calling_realm(&self) -> Option<u32> {
        let f = self.frames.iter().rev().find(|f| !f.code.unit.source.is_internal())?;
        Some(self.realm_of_function(f.func))
    }
    /// The realm of the script that everything that runs began with.
    pub fn entry_realm(&self) -> u32 {
        let f = self.frames.iter().find(|f| !f.code.unit.source.is_internal());
        f.map_or(self.realm, |f| self.realm_of_function(f.func))
    }
    /// GetFunctionRealm (§7.3.24).
    pub fn realm_of_function(&self, mut f: ObjId) -> u32 {
        loop {
            f = match &self.heap[f].kind {
                Kind::Native(n) => return n.realm,
                Kind::Closure(c) => return c.realm,
                Kind::Bound { target, .. } | Kind::Proxy { target: Some(target), .. } => *target,
                _ => return self.realm,
            }
        }
    }
    /// An intrinsic object of any realm.
    pub fn intrinsic_of(&self, realm: u32, p: P) -> ObjId {
        if realm == self.realm { self.p(p) } else { self.parked[realm as usize].intrinsics[p as usize] }
    }

    #[inline(always)]
    pub fn p(&self, p: P) -> ObjId {
        self.intrinsics[p as usize]
    }
    pub fn set_intrinsic(&mut self, p: P, o: ObjId) {
        self.intrinsics[p as usize] = o;
    }

    // ---- memory -------------------------------------------------------

    /// Protects a value until the native function that got it returns.
    #[inline]
    pub fn keep(&mut self, v: Value) {
        if matches!(v, Value::Obj(_) | Value::Str(_) | Value::Big(_)) {
            self.heap.temps.push(v);
        }
    }
    /// Together with [`Vm::release`], limits what long loops keep alive.
    pub fn mark(&self) -> usize {
        self.heap.temps.len()
    }
    pub fn release(&mut self, mark: usize) {
        self.heap.temps.truncate(mark);
    }

    /// Whether some function has not returned yet.
    pub fn is_running(&self) -> bool {
        !self.frames.is_empty()
    }

    /// Keeps a value alive until the handle is dropped.
    pub fn new_handle(&mut self, v: Value) -> u32 {
        match self.free_handles.pop() {
            Some(i) => {
                self.handles[i as usize] = Some(v);
                i
            }
            None => {
                self.handles.push(Some(v));
                self.handles.len() as u32 - 1
            }
        }
    }
    pub fn handle(&self, h: u32) -> Value {
        self.handles.get(h as usize).copied().flatten().unwrap_or_default()
    }
    pub fn drop_handle(&mut self, h: u32) {
        if self.handles.get_mut(h as usize).is_some_and(|x| x.take().is_some()) {
            self.free_handles.push(h);
        }
    }

    pub fn collect_garbage(&mut self) {
        self.wasm.forget_calls();
        if self.trimmed.elapsed().as_secs() >= 5 || self.stress {
            self.trim();
            self.trimmed = std::time::Instant::now();
        }
        // Registers whose use is over may still name what is gone: they were
        // out of sight while a shorter frame lay over them.
        let mut roots: Vec<Value> = self.stack[0..self.top].iter().copied().filter(|&v| self.heap.is_live(v)).collect();
        let mut envs: Vec<EnvId> = self.tries.iter().map(|t| t.env).collect();
        let before = roots.len();
        for f in &self.frames {
            roots.extend([Value::Obj(f.func), f.new_target]);
            roots.extend(f.coroutine.iter().chain(&f.promise).map(|&o| Value::Obj(o)));
            envs.push(f.env);
        }
        roots.extend(self.intrinsics.iter().map(|&o| Value::Obj(o)));
        roots.extend([Value::Obj(self.global), Value::Obj(self.global_this), Value::Obj(self.callee), self.new_target]);
        roots.extend(self.lexicals.iter().map(|l| l.0));
        roots.extend(self.undefined_like.map(Value::Obj));
        self.heap.check(&roots[before..], "frames");
        // Under stress both ways get their turn.
        self.turns = self.turns.wrapping_add(1);
        let all = self.heap.wants_all() || self.stress && self.turns % 8 == 0;
        let mut retired: Vec<Retired> = Vec::new();
        for (i, r) in self.parked.iter().enumerate() {
            let i = i as u32;
            if r.global == ObjId(u32::MAX) {
                continue;
            }
            let mut own = Vec::new();
            own.extend(r.intrinsics.iter().chain([&r.global, &r.global_this]).chain(&r.undefined_like).map(|&o| Value::Obj(o)));
            own.extend(r.lexicals.iter().map(|l| l.0));
            own.extend(&r.permanent);
            if let Some(f) = self.hooks.trace.filter(|_| i != self.realm) {
                f(self, i, &mut own);
            }
            self.heap.check(&own, "realm");
            if all && r.retired && i != self.realm && !self.held.contains(&i) {
                let mut probes = vec![r.global];
                if let Some(f) = self.hooks.probes {
                    f(self, i, &mut probes);
                }
                retired.push(Retired { realm: i, probes, roots: own, envs: Vec::new() });
            } else {
                roots.append(&mut own);
            }
        }
        self.wasm.roots(&self.heap, &mut roots);
        let before = roots.len();
        roots.extend(&self.permanent);
        roots.extend(self.waits.iter().map(|w| Value::Obj(w.promise)));
        roots.extend(self.handles.iter().flatten());
        roots.extend(&self.uncaught);
        roots.extend(self.unhandled.iter().map(|&o| Value::Obj(o)));
        for j in &self.jobs {
            match j {
                Job::React(r, _, v) => {
                    self.heap.each_in_reaction(r, &mut |v| roots.push(v));
                    roots.push(*v);
                }
                Job::Thenable { promise, thenable, then } => {
                    roots.extend([Value::Obj(*promise), Value::Obj(*thenable), *then]);
                }
                Job::Call(f, args) => {
                    roots.push(*f);
                    roots.extend(args);
                }
            }
        }
        self.heap.check(&roots[before..], "held");
        for m in &self.modules {
            match retired.iter_mut().find(|r| r.realm == m.realm) {
                Some(r) => {
                    m.roots(&mut r.roots, &mut r.envs);
                    r.probes.extend(m.namespaces());
                }
                None => m.roots(&mut roots, &mut envs),
            }
        }
        if let Some(f) = self.hooks.trace {
            let before = roots.len();
            f(self, self.realm, &mut roots);
            self.heap.check(&roots[before..], "host");
        }
        // The numbers of objects and realms are used again, so the shapes of a
        // realm that is gone must not be taken for those of another.
        for s in [&mut self.arguments_shape, &mut self.strict_shape, &mut self.match_shape] {
            if retired.iter().any(|r| r.realm == s.0) {
                s.0 = u32::MAX;
            }
        }
        let mut pinned = vec![self.arguments_shape.1, self.strict_shape.1, self.match_shape.1, self.object_shape, self.array_shape, self.regexp_proto_shape];
        pinned.extend(self.fn_shapes);
        for r in &self.parked {
            pinned.extend([r.object_shape, r.array_shape, r.regexp_proto_shape]);
            pinned.extend(r.fn_shapes);
        }
        self.heap.shapes.pinned = pinned;
        for (callback, held) in self.heap.collect(all, roots.into_iter(), envs.into_iter(), &mut retired) {
            self.jobs.push_back(Job::Call(callback, vec![held]));
        }
        let gone: Vec<u32> = retired.into_iter().map(|r| r.realm).collect();
        for &i in &gone {
            self.modules.iter_mut().filter(|m| m.realm == i).for_each(|m| m.forget());
            let nothing = ObjId(u32::MAX);
            let null = ShapeId(1);
            self.parked[i as usize] = Realm {
                intrinsics: Vec::new(),
                global: nothing,
                global_this: nothing,
                lexical_index: FastMap::default(),
                lexicals: Vec::new(),
            constants: Vec::new(),
                object_shape: null,
                array_shape: null,
                fn_shapes: [null; 4],
                immutable_proto: None,
                undefined_like: None,
                typed_ctors: Vec::new(),
                last_match: None,
                regexp_proto_shape: null,
                host: None,
                permanent: Vec::new(),
                retired: true,
            };
        }
        if let Some(f) = self.hooks.swept {
            f(self, &gone);
        }
    }

    // ---- errors -------------------------------------------------------

    pub fn type_error(&mut self, m: impl Into<Str>) -> Value {
        self.make_error(P::TypeError, m)
    }
    pub fn range_error(&mut self, m: impl Into<Str>) -> Value {
        self.make_error(P::RangeError, m)
    }
    pub fn reference_error(&mut self, m: impl Into<Str>) -> Value {
        self.make_error(P::ReferenceError, m)
    }
    pub fn syntax_error(&mut self, m: impl Into<Str>) -> Value {
        self.make_error(P::SyntaxError, m)
    }
    pub fn make_error(&mut self, p: P, m: impl Into<Str>) -> Value {
        let proto = self.p(p);
        let m = m.into();
        Value::Obj(self.error_object(proto, Some(m)))
    }

    pub fn error_object(&mut self, proto: ObjId, message: Option<Str>) -> ObjId {
        let o = self.new_with(Some(proto), Kind::Error(None));
        self.put(o, a::STACK.into(), Value::Empty, WC);
        let mut header = self.error_name(proto);
        if let Some(m) = message {
            if !m.is_empty() {
                header = format!("{header}: {m}");
            }
            let m = self.new_str(m);
            self.put(o, a::MESSAGE.into(), m, WC);
        }
        let trace = self.trace(header.into());
        self.heap[o].kind = Kind::Error(Some(Rc::new(trace)));
        o
    }
    fn error_name(&mut self, proto: ObjId) -> String {
        let mut p = Some(proto);
        while let Some(o) = p {
            if let Some(Prop { value: Value::Str(s), .. }) = self.slot(o, a::NAME.into()) {
                return self.heap.str(s).to_string();
            }
            p = self.proto_of(o);
        }
        "Error".into()
    }

    /// The functions that are running now.
    pub fn trace(&mut self, header: Str) -> Trace {
        let mut frames = Vec::new();
        for i in (0..self.frames.len()).rev() {
            if frames.len() >= self.trace_limit {
                break;
            }
            let f = &self.frames[i];
            if f.code.unit.source.is_internal() && std::env::var_os("RUSTIUM_TRACE").is_none() {
                continue;
            }
            let pc = if i + 1 == self.frames.len() { self.pc } else { f.pc.saturating_sub(1) };
            let (code, func, construct) = (f.code.clone(), f.func, f.construct);
            let is_async = f.coroutine.is_some() && code.is_async;
            let pos = code.position(pc).unwrap_or(0);
            let mut name = self.function_name(func).to_string();
            if construct {
                name = format!("new {}", if name.is_empty() { "<anonymous>" } else { &name });
            } else if is_async && !name.is_empty() {
                name = format!("async {name}");
            }
            frames.push((code, pos, name.into()));
        }
        Trace { header, frames }
    }
    pub fn format_trace(&mut self, t: &Trace) -> String {
        let mut out = t.header.to_string();
        for (code, pos, name) in &t.frames {
            let source = &code.unit.source;
            let (line, column) = source.line_column(*pos);
            let url = if source.url.is_empty() { "<anonymous>" } else { &source.url };
            if name.is_empty() {
                out += &format!("\n    at {url}:{line}:{column}");
            } else {
                out += &format!("\n    at {name} ({url}:{line}:{column})");
            }
        }
        out
    }
    /// Where the running code is: URL, line and column.
    pub fn position(&self) -> Option<(String, u32, u32)> {
        let i = self.frames.iter().rposition(|f| !f.code.unit.source.is_internal())?;
        let f = &self.frames[i];
        let pc = if i + 1 == self.frames.len() { self.pc } else { f.pc.saturating_sub(1) };
        let (line, column) = f.code.unit.source.line_column(f.code.position(pc)?);
        Some((f.code.unit.source.url.clone(), line, column))
    }

    /// Where a function was written: URL, its name, the offset, line and
    /// column.
    pub fn whereabouts(&mut self, f: Value) -> Option<(String, String, u32, u32, u32)> {
        let mut f = f.as_obj()?;
        while let Kind::Bound { target, .. } = self.heap[f].kind {
            f = target;
        }
        let Kind::Closure(c) = &self.heap[f].kind else { return None };
        let (source, at) = (c.unit.source.clone(), c.func.start);
        if source.is_internal() {
            return None;
        }
        let (line, column) = source.line_column(at);
        Some((source.url.clone(), self.function_name(f).to_string(), at, line, column))
    }

    /// The text of an error for people.
    pub fn error_text(&mut self, e: Value) -> String {
        if let Value::Obj(o) = e {
            if matches!(self.heap[o].kind, Kind::Error(_)) {
                if let Some(Prop { value: Value::Str(s), .. }) = self.slot(o, a::STACK.into()) {
                    return self.heap.str(s).to_string();
                }
            }
            let mark = self.mark();
            let s = match self.to_text(e) {
                Ok(s) => s,
                Err(_) => "[object]".into(),
            };
            self.release(mark);
            return s;
        }
        if e.is_empty() {
            return "stopped".into();
        }
        match e {
            Value::Sym(_) => self.describe(e),
            _ => self.to_text(e).unwrap_or_default(),
        }
    }

    // ---- functions ----------------------------------------------------

    /// Shapes of function objects: plain, with `prototype`, and the same for
    /// generators and async functions.
    pub(crate) fn new_closure(&mut self, func: Rc<Func>, unit: Rc<Unit>, name: Value, env: EnvId) -> ObjId {
        let has_proto = func.is_generator || func.kind == FuncKind::Normal && !func.is_async;
        let shape = match (func.is_async, func.is_generator) {
            (false, false) => self.fn_shapes[has_proto as usize],
            (true, false) => self.fn_shapes[2],
            (is_async, _) => {
                let p = self.p(if is_async { P::AsyncGeneratorFunction } else { P::GeneratorFunction });
                let s = self.shape_for(Some(p));
                let s = self.heap.shapes.with(s, a::LENGTH.into(), C);
                let s = self.heap.shapes.with(s, a::NAME.into(), C);
                self.heap.shapes.with(s, a::PROTOTYPE.into(), W)
            }
        };
        let length = Value::Num(func.length() as f64);
        let code = func.code.get().cloned();
        let c = Closure {
            realm: self.realm,
            func,
            unit,
            code,
            env,
            home: None,
            class: None,
        };
        self.heap.allocated += 200;
        let o = self.heap.new_function(shape, c);
        // There may be room from an earlier object.
        let slots = &mut self.heap[o].slots;
        slots.reserve_exact(2 + has_proto as usize);
        slots.extend([length, name]);
        if has_proto {
            slots.push(Value::Empty);
        }
        o
    }

    pub fn new_native(&mut self, name: impl Into<Str>, length: u32, f: Native) -> ObjId {
        self.new_native_with(name, length, f, Vec::new(), false)
    }
    pub fn new_native_with(&mut self, name: impl Into<Str>, length: u32, f: Native, data: Vec<Value>, constructor: bool) -> ObjId {
        let shape = self.fn_shapes[0];
        let name = self.new_str(name);
        let o = self.heap.new_obj(shape, Kind::Native(Box::new(NativeFn { arith: 0, takes: 0, short: 0, realm: self.realm, f, constructor, required: 0, owner: "", guard: 0, data })));
        self.heap[o].slots = vec![Value::Num(length as f64), name];
        o
    }
    /// Says what machine code can call in place of a native function that is
    /// given that many numbers.
    pub(crate) fn as_arith(&mut self, f: ObjId, takes: u8, to: crate::heap::Arith) {
        if let Kind::Native(n) = &mut self.heap[f].kind {
            (n.arith, n.takes) = (to as usize, takes);
        }
    }
    /// A value stored in the native function that is running.
    pub fn captured(&self, i: usize) -> Value {
        self.captured_by(self.callee, i)
    }
    pub fn captured_by(&self, f: ObjId, i: usize) -> Value {
        match &self.heap[f].kind {
            Kind::Native(n) => n.data.get(i).copied().unwrap_or_default(),
            _ => Value::Undefined,
        }
    }
    pub fn set_captured(&mut self, f: ObjId, i: usize, v: Value) {
        if let Kind::Native(n) = &mut self.heap[f].kind {
            n.data[i] = v;
        }
    }

    /// The bytecode of a function, compiled on first use.
    pub(crate) fn code_of(&mut self, f: ObjId) -> Res<Rc<Code>> {
        let Kind::Closure(c) = &self.heap[f].kind else { return Err(self.type_error("not a function")) };
        if let Some(code) = &c.code {
            return Ok(code.clone());
        }
        let (func, unit) = (c.func.clone(), c.unit.clone());
        let code = match func.code.get() {
            Some(c) => c.clone(),
            None => match self.compile_function(&func, &unit) {
                Ok(code) => func.code.get_or_init(|| Rc::new(code)).clone(),
                Err(e) => return Err(self.syntax_error(e)),
            },
        };
        if let Kind::Closure(c) = &mut self.heap[f].kind {
            c.code = Some(code.clone());
        }
        Ok(code)
    }

    /// Compiles a function. After that its syntax tree is of no more use.
    fn compile_function(&mut self, func: &Rc<Func>, unit: &Rc<Unit>) -> Result<Code, String> {
        if func.dropped.get() {
            let body = parse_body(unit.source.text.clone(), &mut self.heap.atoms, func, unit.module.is_some(), &unit.tree.bodies);
            let body = body.map_err(|e| e.message)?;
            number_scopes(func, &body, &self.heap.atoms, &unit.tree.bodies);
            func.body.replace(body);
            func.dropped.set(false);
        }
        let code = compile(func, unit, &mut self.heap.atoms, Part::Function);
        func.drop_body();
        code
    }

    /// Frees the syntax trees of functions that nobody has called so far,
    /// which are most of those on a page. They are parsed again if needed.
    fn trim(&mut self) {
        let mut todo: Vec<Rc<Func>> = Vec::new();
        for o in &self.heap.objs {
            if let Kind::Closure(c) = &o.kind {
                todo.push(c.func.clone());
                todo.extend(c.code.iter().flat_map(|c| c.funcs.iter().map(|f| f.0.clone())));
            }
        }
        while let Some(f) = todo.pop() {
            match f.code.get() {
                // Its own functions have been looked at if the flag is set.
                Some(c) if !f.trimmed.replace(true) => todo.extend(c.funcs.iter().map(|f| f.0.clone())),
                Some(_) => {}
                None => f.drop_body(),
            }
        }
    }

    /// Pushes a frame for the closure whose callee, `this` and arguments are
    /// on the register stack already.
    pub(crate) fn enter(&mut self, f: ObjId, base: usize, argc: usize, ret: u16, new_target: Value, entry: bool) -> Res<()> {
        let Kind::Closure(c) = &self.heap[f].kind else { return Err(self.type_error("not a function")) };
        let env = c.env;
        let implicit = c.is_default();
        if implicit && new_target.is_undefined() {
            let n = self.function_name(f);
            return Err(self.type_error(format!("Class constructor {n} cannot be invoked without 'new'")));
        }
        let code = match &c.code {
            Some(c) => c.clone(),
            None => self.code_of(f)?,
        };
        let construct = !new_target.is_undefined();
        if !construct && matches!(code.kind, FuncKind::Constructor | FuncKind::DerivedConstructor) {
            let n = self.function_name(f);
            return Err(self.type_error(format!("Class constructor {n} cannot be invoked without 'new'")));
        }
        let n = code.nregs as usize;
        if base + n + 1024 > STACK || self.frames.len() >= MAX_FRAMES {
            return Err(self.stack_overflow());
        }
        let extra = match (code.rest, code.arguments) {
            (None, None) => None,
            (Some(r), None) => {
                let from = base + (code.nparams as usize).min(argc);
                let list = self.array_for(base + argc - from);
                let o = &mut self.heap.objs[list.i()];
                if let (Elems::Dense(v), Kind::Array { len, .. }) = (&mut o.elems, &mut o.kind) {
                    v.extend_from_slice(&self.stack[from..base + argc]);
                    *len = v.len() as u32;
                }
                self.heap.allocated += (base + argc - from) * 16;
                Some((Some((r, list)), None))
            }
            (rest, _) => {
                let args = self.stack[base..base + argc].to_vec();
                let arguments = code.arguments.map(|r| (r, self.make_arguments(f, &code, &args)));
                let np = code.nparams as usize;
                let rest = rest.map(|r| (r, self.new_array(args.get(np..).unwrap_or(&[]).to_vec())));
                Some((rest, arguments))
            }
        };
        let given = argc.min(code.nparams as usize);
        self.stack[base + given..base + n].fill(Value::Undefined);
        if let Some((rest, arguments)) = extra {
            for (r, o) in rest.into_iter().chain(arguments) {
                self.stack[base + r as usize] = Value::Obj(o);
            }
        }
        if !code.strict && code.kind != FuncKind::Arrow {
            let this = self.stack[base - 1];
            match this {
                Value::Obj(_) => {}
                Value::Undefined | Value::Null => self.stack[base - 1] = Value::Obj(self.global_this),
                Value::Empty => {}
                _ => self.stack[base - 1] = Value::Obj(self.to_object(this)?),
            }
        }
        let promise = if code.is_async && !code.is_generator { Some(self.new_promise()) } else { None };
        self.push_frame(Frame {
            code,
            pc: 0,
            base,
            env,
            func: f,
            new_target,
            tries: self.tries.len(),
            coroutine: None,
            promise,
            ret,
            entry,
            construct,
            plain: !entry && !construct && promise.is_none(),
            back: 0,
        });
        Ok(())
    }
    /// Always inline, or the parts of the frame go through memory twice.
    #[inline(always)]
    pub(crate) fn push_frame(&mut self, f: Frame) {
        if let Some(caller) = self.frames.last_mut() {
            caller.pc = self.pc + 1;
        }
        self.frames.reserve(1);
        let n = self.frames.len();
        let Frame { code, pc, base, env, func, new_target, tries, coroutine, promise, ret, entry, construct, plain, back } = f;
        // SAFETY: there is room for one more, and all its fields get written.
        // One by one they need not be put together elsewhere and then moved,
        // which takes processors long right after they were written.
        unsafe {
            let to = self.frames.as_mut_ptr().add(n);
            macro_rules! write {
                ($($f:ident)*) => { $((&raw mut (*to).$f).write($f);)* };
            }
            let new_target = new_target.read();
            write!(code pc base env func new_target tries coroutine promise ret entry construct plain back);
            self.frames.set_len(n + 1);
        }
    }

    fn make_arguments(&mut self, f: ObjId, code: &Code, args: &[Value]) -> ObjId {
        let proto = self.p(P::Object);
        let mapped = code.mapped.as_ref().map_or(Vec::new(), |m| {
            // Most functions have none that is also a variable of a closure.
            if m.iter().all(|&s| s == u16::MAX) {
                return Vec::new();
            }
            m.iter().take(args.len()).map(|&s| (s != u16::MAX).then_some(s)).collect()
        });
        let usual = !code.strict && !(code.mapped.is_none() && !self.is_simple_sloppy(f));
        let values = Value::Obj(self.p(P::ArrayValues));
        let callee = Value::Obj(if usual { f } else { self.p(P::StrictCallee) });
        {
            let (realm, shape) = if usual { self.arguments_shape } else { self.strict_shape };
            if realm == self.realm {
                // They all look the same at first.
                let o = self.heap.new_obj(shape, Kind::Arguments { env: NO_ENV, mapped });
                let obj = &mut self.heap.objs[o.i()];
                match &mut obj.elems {
                    Elems::Dense(l) => l.extend_from_slice(args),
                    e => *e = Elems::Dense(args.to_vec()),
                }
                obj.slots.extend_from_slice(&[Value::Num(args.len() as f64), callee, values]);
                self.heap.allocated += args.len() * 16 + 48;
                return o;
            }
        }
        let o = self.new_with(Some(proto), Kind::Arguments { env: NO_ENV, mapped });
        self.heap[o].elems = Elems::Dense(args.to_vec());
        self.put(o, a::LENGTH.into(), Value::Num(args.len() as f64), WC);
        self.put(o, a::CALLEE.into(), callee, if usual { WC } else { ACCESSOR });
        self.put(o, PropKey::Sym(SYM_ITERATOR), values, WC);
        let shape = if usual { &mut self.arguments_shape } else { &mut self.strict_shape };
        *shape = (self.realm, self.heap[o].shape);
        o
    }
    /// Remembers what the getter of a property of the global object gives, which
    /// can't be changed.
    pub fn add_constant(&mut self, name: &str, v: Value) {
        let name = self.heap.atoms.intern(name);
        self.constants.push((name, self.lexicals.len() as u32));
        self.lexicals.push((v, true));
    }
    /// Forgets the constants of a page: a worker has no window or document.
    pub fn drop_constants(&mut self) {
        self.constants.clear();
    }
    fn is_simple_sloppy(&self, f: ObjId) -> bool {
        matches!(&self.heap[f].kind, Kind::Closure(c) if !c.func.strict && c.func.is_simple())
    }

    /// Calls any function from native code.
    pub fn call(&mut self, f: Value, this: Value, args: &[Value]) -> Res {
        let Value::Obj(id) = f else { return Err(self.not_callable(f)) };
        let r = self.call_member(f, id, this, args);
        if r.is_err() && !self.parked.is_empty() {
            return r.or_else(|e| self.elsewhere(id, this, args, e));
        }
        r
    }
    #[inline(always)]
    fn call_member(&mut self, f: Value, id: ObjId, this: Value, args: &[Value]) -> Res {
        if !self.parked.is_empty() {
            if let Some(r) = self.other_realm(id, this) {
                let caller = self.caller;
                self.held.extend([self.realm, r]);
                let before = self.switch(r);
                self.caller = before;
                let r = self.call_here(f, id, this, args);
                self.switch(before);
                self.held.truncate(self.held.len() - 2);
                self.caller = caller;
                return r;
            }
        }
        self.call_here(f, id, this, args)
    }
    /// Members of the platform's objects also work on those of other realms.
    /// Those written as scripts know only the objects of their own, so when one
    /// complains, the same member that the object itself has gets its turn.
    #[cold]
    fn elsewhere(&mut self, f: ObjId, this: Value, args: &[Value], e: Value) -> Res {
        let own = |vm: &Vm, f: ObjId| match &vm.heap[f].kind {
            Kind::Closure(c) if c.unit.source.is_internal() => Some(c.realm),
            Kind::Native(n) => Some(n.realm),
            _ => None,
        };
        let (Some(realm), Value::Obj(o), Value::Obj(error)) = (own(self, f), this, e) else { return Err(e) };
        if !matches!(self.heap[error].kind, Kind::Error { .. }) {
            return Err(e);
        }
        let Some(Prop { value: Value::Str(m), .. }) = self.get_own(error, a::MESSAGE.into())? else { return Err(e) };
        let m = self.heap.str(m).to_string();
        if m != "Illegal invocation" && !m.starts_with("Cannot read properties of undefined") && !m.ends_with("is not a function") {
            return Err(e);
        }
        let name = self.function_name(f).to_string();
        let (part, name) = match name.split_once(' ') {
            Some((p @ ("get" | "set"), n)) => (p, n),
            _ => ("", &name[..]),
        };
        let key = PropKey::Str(self.heap.atoms.intern(name));
        let o = match self.heap[o].kind {
            Kind::Proxy { target: Some(t), .. } => t,
            _ => o,
        };
        let mut next = self.proto_of(o);
        while let Some(p) = next {
            if matches!(self.heap[p].kind, Kind::Proxy { .. }) {
                break;
            }
            if let Some(found) = self.get_own(p, key)? {
                let member = match (part, found.value) {
                    ("", v) => v,
                    (_, Value::Obj(a)) => match self.heap[a].kind {
                        Kind::Accessor { get, set } => if part == "get" { get } else { set },
                        _ => break,
                    },
                    _ => break,
                };
                match member {
                    Value::Obj(m) if own(self, m).is_some_and(|r| r != realm) => return self.call(member, this, args),
                    _ => break,
                }
            }
            next = self.proto_of(p);
        }
        Err(e)
    }
    fn call_here(&mut self, f: Value, id: ObjId, this: Value, args: &[Value]) -> Res {
        match &self.heap[id].kind {
            Kind::Native(n) => {
                let native = n.f;
                if n.guard != 0 && !self.is_for(n.guard, this) {
                    return Err(self.type_error("Illegal invocation"));
                }
                if args.len() < n.required as usize {
                    return Err(self.too_few_arguments(id, args.len()));
                }
                self.check_stack()?;
                let (callee, target) = (self.callee, self.new_target);
                (self.callee, self.new_target) = (id, Value::Undefined);
                let r = native(self, this, args);
                (self.callee, self.new_target) = (callee, target);
                if let Ok(v) = r {
                    self.keep(v);
                }
                r
            }
            Kind::Closure(_) => self.call_closure(id, this, args, Value::Undefined),
            Kind::Bound { target, this, args: first } => {
                let (target, this) = (*target, *this);
                let all: Vec<Value> = first.iter().chain(args).copied().collect();
                self.check_stack()?;
                self.call(Value::Obj(target), this, &all)
            }
            Kind::Proxy { callable: true, .. } => {
                self.check_stack()?;
                self.proxy_call(id, this, args)
            }
            _ => Err(self.not_callable(f)),
        }
    }
    /// Whether an object is of a class of the embedder's.
    #[inline]
    pub(crate) fn is_for(&self, class: u32, this: Value) -> bool {
        match this {
            Value::Obj(o) => match &self.heap.objs[o.i()].kind {
                Kind::Platform(h) | Kind::Host(h) => h.class == class || (self.is_class)(h.class, class),
                _ => false,
            },
            _ => false,
        }
    }
    pub(crate) fn too_few_arguments(&mut self, f: ObjId, given: usize) -> Value {
        let Kind::Native(n) = &self.heap[f].kind else { return Value::Undefined };
        let (n, owner, constructor) = (n.required, n.owner, n.constructor);
        let name = self.function_name(f);
        let what = if constructor {
            format!("Failed to construct '{name}'")
        } else if owner.is_empty() {
            format!("Failed to execute '{name}'")
        } else {
            format!("Failed to execute '{name}' on '{owner}'")
        };
        let s = if n == 1 { "" } else { "s" };
        self.type_error(format!("{what}: {n} argument{s} required, but only {given} present."))
    }
    /// Whether no script is running.
    pub fn is_idle(&self) -> bool {
        self.frames.is_empty()
    }
    /// Whether no script of a page is running.
    pub fn is_internal(&self) -> bool {
        self.frames.iter().rev().all(|f| f.code.unit.source.is_internal())
    }
    fn not_callable(&mut self, f: Value) -> Value {
        let what = self.describe(f);
        self.type_error(format!("{what} is not a function"))
    }

    fn call_closure(&mut self, f: ObjId, this: Value, args: &[Value], new_target: Value) -> Res {
        self.check_stack()?;
        if self.sampling {
            self.hooks.tick.is_some_and(|f| f(self));
        }
        let at = self.top;
        if at + args.len() + 1024 > STACK {
            return Err(self.stack_overflow());
        }
        self.stack[at] = Value::Obj(f);
        self.stack[at + 1] = this;
        // Word by word, as they were just written that way.
        for (i, v) in args.iter().enumerate() {
            self.stack[at + 2 + i] = v.read();
        }
        self.run_closure(f, at, args.len(), new_target)
    }
    /// Calls back into scripts. The arguments go where the function wants them
    /// at once, without a slice in between.
    #[inline(always)]
    pub(crate) fn call_with<const N: usize>(&mut self, f: Value, this: Value, args: [Value; N]) -> Res {
        let at = self.top;
        let near = matches!(f, Value::Obj(id) if matches!(&self.heap.objs[id.i()].kind, Kind::Closure(c) if c.realm == self.realm));
        let (Value::Obj(id), true) = (f, near && !self.sampling && at + N + 1024 <= STACK) else { return self.call(f, this, &args) };
        self.check_stack()?;
        self.stack[at] = f;
        self.stack[at + 1] = this;
        for (to, v) in self.stack[at + 2..at + 2 + N].iter_mut().zip(&args) {
            *to = v.read();
        }
        self.run_closure(id, at, N, Value::Undefined)
    }
    /// Runs a function that lies on the stack with all that it needs.
    fn run_closure(&mut self, f: ObjId, at: usize, n: usize, new_target: Value) -> Res {
        self.top = at + 2 + n;
        let (callee, target, pc) = (self.callee, self.new_target.read(), self.pc);
        let mut out = Value::Empty;
        let ran = if new_target.is_undefined() { self.run_machine_code(f, at + 2, n, &mut out) } else { Ran::Not };
        let r = match ran {
            Ran::Through => {
                self.top = at;
                (self.callee, self.new_target, self.pc) = (callee, target, pc);
                let v = out.solid();
                self.keep(v);
                return Ok(v);
            }
            Ran::Not => match self.enter(f, at + 2, n, NO_REG, new_target, true) {
                Ok(()) => self.run(None),
                Err(e) => Err(e),
            },
            Ran::Thrown => self.run(Some(out)),
            Ran::Partly => self.run_on(None, true),
        };
        self.top = at;
        (self.callee, self.new_target, self.pc) = (callee, target, pc);
        if let Ok(v) = r {
            self.keep(v);
        }
        r
    }

    /// Calls a method by name.
    pub fn invoke(&mut self, v: Value, key: impl Into<PropKey>, args: &[Value]) -> Res {
        let key = key.into();
        let f = self.get_v(v, key)?;
        if !self.is_callable(f) {
            let (k, what) = (self.key_text(key), self.describe(v));
            return Err(self.type_error(format!("{what}.{k} is not a function")));
        }
        self.call(f, v, args)
    }

    pub fn construct(&mut self, f: ObjId, args: &[Value], new_target: ObjId) -> Res<ObjId> {
        if !self.parked.is_empty() {
            if let Some(r) = self.other_realm(f, Value::Undefined) {
                let caller = self.caller;
                self.held.extend([self.realm, r]);
                let before = self.switch(r);
                self.caller = before;
                let r = self.construct_here(f, args, new_target);
                self.switch(before);
                self.held.truncate(self.held.len() - 2);
                self.caller = caller;
                return r;
            }
        }
        self.construct_here(f, args, new_target)
    }
    fn construct_here(&mut self, f: ObjId, args: &[Value], new_target: ObjId) -> Res<ObjId> {
        self.check_stack()?;
        let r = match &self.heap[f].kind {
            Kind::Native(n) if n.constructor => {
                let native = n.f;
                if args.len() < n.required as usize {
                    return Err(self.too_few_arguments(f, args.len()));
                }
                let (callee, target) = (self.callee, self.new_target);
                (self.callee, self.new_target) = (f, Value::Obj(new_target));
                let r = native(self, Value::Undefined, args);
                (self.callee, self.new_target) = (callee, target);
                r?
            }
            Kind::Closure(c) if c.is_default() => {
                let o = if c.class.as_ref().is_some_and(|c| c.derived) {
                    let parent = self.super_constructor(f)?;
                    self.construct(parent, args, new_target)?
                } else {
                    self.create_from(new_target, P::Object, Kind::Ordinary)?
                };
                self.init_fields(f, Value::Obj(o))?;
                Value::Obj(o)
            }
            Kind::Closure(c) if self.is_constructor(Value::Obj(f)) => {
                let this = if c.func.kind == FuncKind::DerivedConstructor {
                    Value::Empty
                } else {
                    Value::Obj(self.create_from(new_target, P::Object, Kind::Ordinary)?)
                };
                self.call_closure(f, this, args, Value::Obj(new_target))?
            }
            Kind::Bound { target, args: first, .. } => {
                let target = *target;
                let all: Vec<Value> = first.iter().chain(args).copied().collect();
                let nt = if new_target == f { target } else { new_target };
                return self.construct(target, &all, nt);
            }
            Kind::Proxy { constructor: true, .. } => self.proxy_construct(f, args, new_target)?,
            _ => {
                let what = self.describe_object(f);
                return Err(self.type_error(format!("{what} is not a constructor")));
            }
        };
        match r {
            Value::Obj(o) => {
                self.keep(r);
                Ok(o)
            }
            _ => Err(self.type_error("Constructor did not return an object")),
        }
    }
    /// The parent class, which `super()` calls.
    pub(crate) fn super_constructor(&mut self, f: ObjId) -> Res<ObjId> {
        let parent = self.get_proto(f)?;
        match parent {
            Some(p) if self.is_constructor(Value::Obj(p)) => Ok(p),
            _ => {
                let (p, n) = (self.describe(parent.into()), self.function_name(f));
                let n = if n.is_empty() { "anonymous class".to_string() } else { format!("class '{n}'") };
                Err(self.type_error(format!("Super constructor {p} of {n} is not a constructor")))
            }
        }
    }
    /// Constructs with the class itself as `new.target`.
    pub fn new_instance(&mut self, class: Value, args: &[Value]) -> Res<ObjId> {
        match class {
            Value::Obj(c) if self.is_constructor(class) => self.construct(c, args, c),
            _ => {
                let what = self.describe(class);
                Err(self.type_error(format!("{what} is not a constructor")))
            }
        }
    }

    /// The prototype for objects that `new_target` constructs.
    pub fn proto_from(&mut self, new_target: Value, default: P) -> Res<ObjId> {
        if let Value::Obj(t) = new_target {
            if let Value::Obj(p) = self.prototype_property(t)? {
                return Ok(p);
            }
            if !self.parked.is_empty() {
                return Ok(self.intrinsic_of(self.realm_of_function(t), default));
            }
        }
        Ok(self.p(default))
    }
    pub fn create_from(&mut self, new_target: ObjId, default: P, kind: Kind) -> Res<ObjId> {
        let p = self.proto_from(Value::Obj(new_target), default)?;
        Ok(self.new_with(Some(p), kind))
    }

    /// Gives a new object the fields and private methods of a class.
    pub(crate) fn init_fields(&mut self, f: ObjId, o: Value) -> Res<()> {
        let count = |vm: &Vm| match &vm.heap[f].kind {
            Kind::Closure(c) => c.class.as_ref().map_or(0, |c| c.fields.len()),
            _ => 0,
        };
        for methods in [true, false] {
            for i in 0..count(self) {
                let Kind::Closure(c) = &self.heap[f].kind else { continue };
                let Some(&Field { key, init, kind }) = c.class.as_ref().and_then(|c| c.fields.get(i)) else { continue };
                if (kind < 3) != methods {
                    continue;
                }
                let value = match init {
                    Some(g) if methods => Value::Obj(g),
                    Some(g) => self.call(Value::Obj(g), o, &[])?,
                    None => Value::Undefined,
                };
                let private = matches!(key, Value::Sym(s) if self.heap.syms[s.i()].private);
                if private {
                    self.define_private(o, key, value, kind)?;
                } else if let Value::Obj(o) = o {
                    let key = self.to_key(key)?;
                    self.create(o, key, value)?;
                }
            }
        }
        Ok(())
    }

    // ---- scripts ------------------------------------------------------

    pub(crate) fn syntax_failure(&mut self, e: SyntaxError, source: &Rc<Source>) -> Value {
        let v = self.syntax_error(e.message.as_str());
        if let Value::Obj(o) = v {
            // Where the mistake is matters more than who asked to parse it.
            let (line, column) = source.line_column(e.pos);
            let url = if source.url.is_empty() { "<anonymous>" } else { &source.url };
            let s = format!("{url}:{line}:{column}\nSyntaxError: {}", e.message);
            let s = self.new_str(s);
            self.put(o, a::STACK.into(), s, WC);
        }
        v
    }

    pub fn new_source(text: &str, url: &str, first_line: u32) -> Rc<Source> {
        Vm::new_source_of(text, url, first_line, None)
    }
    pub fn new_source_of(text: &str, url: &str, first_line: u32, host: Option<Rc<dyn std::any::Any>>) -> Rc<Source> {
        Rc::new(Source { text: text.into(), url: url.into(), base: url.into(), host, first_line, lines: OnceCell::new(), before: OnceCell::new() })
    }
    /// What the host gave with the running script.
    pub fn host_of_script(&self) -> Option<Rc<dyn std::any::Any>> {
        self.frames.last().and_then(|f| f.code.unit.source.host.clone())
    }

    /// The source of code made while running, which imports relative to the
    /// script that made it.
    fn nested_source(&self, text: &str) -> Rc<Source> {
        let base = self.base_url();
        Rc::new(Source { text: text.into(), url: String::new(), base, host: self.host_of_script(), first_line: 1, lines: OnceCell::new(), before: OnceCell::new() })
    }
    /// The URL of the running script, for resolving others.
    pub fn base_url(&self) -> String {
        self.frames.last().map_or(String::new(), |f| f.code.unit.source.base.clone())
    }

    /// Prepares a classic script. The result is a function to call.
    pub fn compile_script(&mut self, source: Rc<Source>) -> Res<ObjId> {
        let parsed = parse_program(source.text.clone(), &mut self.heap.atoms, Context::default(), false, Vec::new());
        let func = parsed.and_then(|f| analyze(&f, ScopeKind::Global, None, &self.heap.atoms).map(|t| (f, t)));
        let (func, tree) = match func {
            Ok(x) => x,
            Err(e) => return Err(self.syntax_failure(e, &source)),
        };
        let unit = Rc::new(Unit { tree: Rc::new(tree), source, module: None });
        self.program_closure(Rc::new(func), unit, Part::Program, NO_ENV)
    }
    pub(crate) fn program_closure(&mut self, func: Rc<Func>, unit: Rc<Unit>, part: Part, env: EnvId) -> Res<ObjId> {
        let code = match compile(&func, &unit, &mut self.heap.atoms, part) {
            Ok(c) => Rc::new(c),
            Err(e) => return Err(self.syntax_error(e)),
        };
        let name = self.atom_value(a::EMPTY);
        let f = self.new_closure(func, unit, name, env);
        if let Kind::Closure(c) = &mut self.heap[f].kind {
            c.code = Some(code);
        }
        Ok(f)
    }

    /// Compiles such a script ahead of time.
    pub fn prepare_internal(&mut self, text: &'static str, url: &str) {
        let mark = self.mark();
        if let Ok(f) = self.compile_script(Vm::new_source(text, url, 1)) {
            if let Kind::Closure(c) = &self.heap[f].kind {
                if let Some(code) = &c.code {
                    self.internal.insert(text.as_ptr() as usize, (c.func.clone(), c.unit.clone(), code.clone()));
                }
            }
        }
        self.release(mark);
    }
    /// Runs a script of the program itself. It is compiled only once, however
    /// many realms run it.
    pub fn run_internal(&mut self, text: &'static str, url: &str) -> Res {
        let key = text.as_ptr() as usize;
        let known = self.internal.get(&key).cloned();
        let mark = self.mark();
        let f = match known {
            Some((func, unit, code)) => {
                let name = self.atom_value(a::EMPTY);
                let f = self.new_closure(func, unit, name, NO_ENV);
                if let Kind::Closure(c) = &mut self.heap[f].kind {
                    c.code = Some(code);
                }
                Ok(f)
            }
            None => {
                let f = self.compile_script(Vm::new_source(text, url, 1));
                if let Ok(Kind::Closure(c)) = f.as_ref().map(|&f| &self.heap[f].kind) {
                    if let Some(code) = &c.code {
                        self.internal.insert(key, (c.func.clone(), c.unit.clone(), code.clone()));
                    }
                }
                f
            }
        };
        let r = f.and_then(|f| self.call(Value::Obj(f), Value::Obj(self.global_this), &[]));
        self.release(mark);
        let (Ok(v) | Err(v)) = r;
        self.keep(v);
        r
    }

    /// Runs a classic script and gives the value of its last statement.
    pub fn run_script(&mut self, text: &str, url: &str) -> Res {
        let mark = self.mark();
        let source = Vm::new_source(text, url, 1);
        let r = match self.compile_script(source) {
            Ok(f) => self.call(Value::Obj(f), Value::Obj(self.global_this), &[]),
            Err(e) => Err(e),
        };
        self.release(mark);
        let (Ok(v) | Err(v)) = r;
        self.keep(v);
        r
    }

    /// `eval`. `scope` and `env` tell where a direct call stands.
    pub(crate) fn eval(&mut self, src: Value, place: Option<(Rc<Unit>, ScopeId, EnvId)>) -> Res {
        let text = match (src, self.hooks.code) {
            (Value::Str(s), hook) => {
                let text = source_text(&self.heap.str(s));
                match hook {
                    Some(f) => f(self, &[src], &text, true)?.unwrap_or(text),
                    None => text,
                }
            }
            (Value::Obj(_), Some(f)) => match f(self, &[src], "", true)? {
                Some(t) => t,
                None => return Ok(src),
            },
            _ => return Ok(src),
        };
        let source = self.nested_source(&text);
        let mut cx = Context::default();
        let mut privates = Vec::new();
        let mut func_this = Value::Obj(self.global_this);
        if let Some((unit, scope, env)) = &place {
            cx.strict = unit.tree.scope(*scope).strict;
            privates = unit.tree.private_names(*scope);
            // Only functions other than arrow functions have `new.target`.
            if let Some(f) = self.special_value(&unit.tree, *scope, *env, a::P_CALLEE).filter(|_| in_function(&unit.tree, *scope)) {
                if let Value::Obj(f) = f {
                    if let Kind::Closure(c) = &self.heap[f].kind {
                        cx.new_target = true;
                        cx.super_prop = c.home.is_some();
                        cx.super_call = c.func.kind == FuncKind::DerivedConstructor;
                        cx.no_arguments = c.func.kind == FuncKind::ClassInit;
                    }
                }
            }
            func_this = Value::Undefined;
        }
        let outer = place.as_ref().map(|(u, s, _)| (u.tree.clone(), *s));
        let parsed = parse_program(source.text.clone(), &mut self.heap.atoms, cx, false, privates);
        let func = parsed.and_then(|f| analyze(&f, ScopeKind::Eval, outer, &self.heap.atoms).map(|t| (f, t)));
        let (func, tree) = match func {
            Ok(x) => x,
            Err(e) => return Err(self.syntax_failure(e, &source)),
        };
        if !func.strict {
            self.check_eval_vars(&tree, func.scope.get(), place.as_ref().map(|p| p.1))?;
        }
        let module = place.as_ref().and_then(|p| p.0.module);
        let env = place.as_ref().map_or(NO_ENV, |p| p.2);
        let unit = Rc::new(Unit { tree: Rc::new(tree), source, module });
        let f = self.program_closure(Rc::new(func), unit, Part::Program, env)?;
        self.call(Value::Obj(f), func_this, &[])
    }

    /// Variables of sloppy `eval` code must not collide with `let` variables
    /// on their way out.
    fn check_eval_vars(&mut self, tree: &ScopeTree, id: ScopeId, scope: Option<ScopeId>) -> Res<()> {
        let names: Vec<Atom> = tree.scope(id).vars.iter().filter(|v| !v.kind.has_dead_zone() && v.kind != Bind::Special).map(|v| v.name).collect();
        let mut at = tree.outer.clone();
        let mut hit = None;
        'out: while let Some((t, mut s)) = at {
            debug_assert!(scope.is_some());
            while s != NO_SCOPE {
                let sc = t.scope(s);
                let lexical = |v: &crate::scope::Var| match v.kind {
                    Bind::BlockFunction | Bind::BlockGenerator => sc.kind != ScopeKind::Function,
                    // Code in default values cannot redeclare parameters.
                    Bind::Param | Bind::Arguments => sc.separate_body,
                    k => k.has_dead_zone(),
                };
                if sc.kind != ScopeKind::Global {
                    hit = names.iter().find(|&&n| sc.find(n).is_some_and(|i| lexical(&sc.vars[i]))).copied();
                    if hit.is_some() {
                        break 'out;
                    }
                }
                if matches!(sc.kind, ScopeKind::Function | ScopeKind::Arrow | ScopeKind::Body | ScopeKind::Module) {
                    // `arguments` in default values belongs to the function.
                    break 'out;
                }
                if sc.kind == ScopeKind::Eval && sc.strict {
                    break 'out;
                }
                s = sc.parent;
            }
            at = t.outer.clone();
        }
        if hit.is_none() {
            hit = names.iter().find(|n| self.lexical_index.contains_key(n)).copied().filter(|_| self.eval_is_global(tree));
        }
        match hit {
            Some(n) => {
                let n = self.heap.atoms.get(n).to_string();
                Err(self.syntax_error(format!("Identifier '{n}' has already been declared")))
            }
            None => Ok(()),
        }
    }
    fn eval_is_global(&self, tree: &ScopeTree) -> bool {
        let mut at = tree.outer.clone();
        while let Some((t, mut s)) = at {
            while s != NO_SCOPE {
                if matches!(t.scope(s).kind, ScopeKind::Function | ScopeKind::Arrow | ScopeKind::Body | ScopeKind::Module) {
                    return false;
                }
                s = t.scope(s).parent;
            }
            at = t.outer.clone();
        }
        true
    }

    /// Reads one of the hidden variables of the function around a scope.
    pub(crate) fn special_value(&self, tree: &Rc<ScopeTree>, scope: ScopeId, env: EnvId, name: Atom) -> Option<Value> {
        let (mut tree, mut id, mut env) = (tree.clone(), scope, env);
        loop {
            while id != NO_SCOPE {
                let s = tree.scope(id);
                if let Some(v) = s.find(name).map(|i| &s.vars[i]) {
                    return v.captured.then(|| self.heap.envs[env.i()].vars[v.slot as usize]);
                }
                if s.env_size > 0 {
                    env = self.heap.envs[env.i()].parent;
                }
                id = s.parent;
            }
            let (t, s) = tree.outer.clone()?;
            (tree, id) = (t, s);
        }
    }

    /// What the `Function` constructor and its relatives do.
    pub fn new_function(&mut self, args: &[Value], prefix: &str, new_target: Value, default: P) -> Res {
        let mut params = String::new();
        let (body, first) = args.split_last().map_or((Value::Undefined, args), |(b, f)| (*b, f));
        for (i, &p) in first.iter().enumerate() {
            if i > 0 {
                params.push(',');
            }
            let p = self.to_str(p)?;
            params += &source_text(&p);
        }
        let body = if args.is_empty() { String::new() } else { source_text(&self.to_str(body)?) };
        let text = format!("({prefix} anonymous({params}\n) {{\n{body}\n}})");
        // Parameters and body must each make sense on their own.
        for part in [format!("({prefix} anonymous(\n) {{\n{body}\n}})"), format!("({prefix} anonymous({params}\n) {{\n}})")] {
            let source = Vm::new_source(&part, "", 1);
            if let Err(e) = parse_function(source.text.clone(), &mut self.heap.atoms) {
                return Err(self.syntax_failure(e, &source));
            }
        }
        let source = self.nested_source(&text);
        let parsed = parse_function(source.text.clone(), &mut self.heap.atoms).and_then(|f| {
            let program = empty_program(vec![Stmt::Expr(Expr::Func(f.clone()))]);
            analyze(&program, ScopeKind::Global, None, &self.heap.atoms).map(|t| (f, t))
        });
        let (func, tree) = match parsed {
            Ok(x) => x,
            Err(e) => return Err(self.syntax_failure(e, &source)),
        };
        let unit = Rc::new(Unit { tree: Rc::new(tree), source, module: None });
        let name = self.atom_value(a::ANONYMOUS);
        let f = self.new_closure(func, unit, name, NO_ENV);
        if let Value::Obj(t) = new_target {
            if t != self.callee {
                let proto = self.proto_from(new_target, default)?;
                self.force_proto(f, Some(proto));
            }
        }
        Ok(Value::Obj(f))
    }

    // ---- promises -----------------------------------------------------

    pub fn new_promise(&mut self) -> ObjId {
        let p = Promise { state: PromiseState::Pending, value: Value::Undefined, reactions: Vec::new(), handled: false };
        self.new_kind(P::Promise, Kind::Promise(Box::new(p)))
    }
    pub fn promise(&self, p: ObjId) -> Option<&Promise> {
        match &self.heap[p].kind {
            Kind::Promise(p) => Some(p),
            _ => None,
        }
    }
    fn settle(&mut self, p: ObjId, state: PromiseState, v: Value) {
        let Kind::Promise(d) = &mut self.heap[p].kind else { return };
        if d.state != PromiseState::Pending {
            return;
        }
        (d.state, d.value) = (state, v);
        let reactions = std::mem::take(&mut d.reactions);
        if state == PromiseState::Rejected && !d.handled {
            self.unhandled.push(p);
        }
        self.jobs.extend(reactions.into_iter().map(|r| Job::React(r, state, v)));
    }
    pub fn reject_promise(&mut self, p: ObjId, v: Value) {
        self.settle(p, PromiseState::Rejected, v);
    }
    /// Fulfills a promise, or makes it follow `v` if that is a thenable.
    pub fn resolve_promise(&mut self, p: ObjId, v: Value) {
        let Value::Obj(o) = v else { return self.settle(p, PromiseState::Fulfilled, v) };
        if o == p {
            let e = self.type_error("Chaining cycle detected for promise #<Promise>");
            return self.reject_promise(p, e);
        }
        match self.get(o, a::THEN) {
            Err(e) => self.reject_promise(p, e),
            Ok(then) if self.is_callable(then) => self.jobs.push_back(Job::Thenable { promise: p, thenable: o, then }),
            Ok(_) => self.settle(p, PromiseState::Fulfilled, v),
        }
    }
    pub fn add_reaction(&mut self, p: ObjId, r: Reaction) {
        let Kind::Promise(d) = &mut self.heap[p].kind else { return };
        let was_handled = std::mem::replace(&mut d.handled, true);
        let (state, value) = (d.state, d.value);
        if state == PromiseState::Pending {
            // There is hardly ever a second one.
            d.reactions.reserve_exact(d.reactions.is_empty() as usize);
            d.reactions.push(r);
            return;
        }
        if state == PromiseState::Rejected && !was_handled {
            self.unhandled.retain(|&x| x != p);
        }
        self.jobs.push_back(Job::React(r, state, value));
    }

    /// The functions that `new Promise` passes to its argument.
    pub fn resolving_functions(&mut self, p: ObjId) -> (Value, Value) {
        fn done(vm: &mut Vm) -> Option<ObjId> {
            let (Value::Obj(p), Value::Obj(flag)) = (vm.captured(0), vm.captured(1)) else { return None };
            match &mut vm.heap[flag].kind {
                Kind::Boolean(done) if !*done => *done = true,
                _ => return None,
            }
            Some(p)
        }
        fn resolve(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
            if let Some(p) = done(vm) {
                vm.resolve_promise(p, arg(args, 0));
            }
            Ok(Value::Undefined)
        }
        fn reject(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
            if let Some(p) = done(vm) {
                vm.reject_promise(p, arg(args, 0));
            }
            Ok(Value::Undefined)
        }
        let flag = Value::Obj(self.new_with(None, Kind::Boolean(false)));
        let r = self.new_native_with("", 1, resolve, vec![Value::Obj(p), flag], false);
        let j = self.new_native_with("", 1, reject, vec![Value::Obj(p), flag], false);
        (Value::Obj(r), Value::Obj(j))
    }

    /// A promise for the value; the value itself if it is a promise already.
    pub fn promise_for(&mut self, v: Value) -> Res<ObjId> {
        if let Value::Obj(o) = v {
            if self.promise(o).is_some() {
                // Few have properties of their own, so that is not looked for.
                let from = if self.heap[o].slots.is_empty() { self.proto_of(o).unwrap_or(o) } else { o };
                let c = self.get_with(from, a::CONSTRUCTOR.into(), v)?;
                if matches!(c, Value::Obj(c) if c == self.p(P::PromiseCtor)) {
                    return Ok(o);
                }
            }
        }
        let p = self.new_promise();
        self.resolve_promise(p, v);
        Ok(p)
    }

    /// Runs promise callbacks until there are none left.
    pub fn run_jobs(&mut self) {
        while let Some(j) = self.jobs.pop_front() {
            let mark = self.mark();
            self.run_job(j);
            self.release(mark);
            if self.heap.wants_collection() {
                self.collect_garbage();
            }
        }
    }

    fn run_job(&mut self, j: Job) {
        match j {
            Job::Call(f, args) => {
                args.iter().for_each(|&v| self.keep(v));
                self.keep(f);
                if let Err(e) = self.call(f, Value::Undefined, &args) {
                    self.uncaught.push(e);
                }
            }
            Job::Thenable { promise, thenable, then } => {
                [Value::Obj(promise), Value::Obj(thenable), then].into_iter().for_each(|v| self.keep(v));
                let ordinary = matches!(then, Value::Obj(t) if t == self.p(P::PromiseThen));
                if ordinary && self.promise(thenable).is_some() && self.has_ordinary_constructor(thenable) {
                    return self.add_reaction(thenable, Reaction::Forward(promise));
                }
                let (resolve, reject) = self.resolving_functions(promise);
                if let Err(e) = self.call(then, Value::Obj(thenable), &[resolve, reject]) {
                    let _ = self.call(reject, Value::Undefined, &[e]);
                }
            }
            Job::React(r, state, v) => {
                self.keep(v);
                let (mut all, mut n) = ([Value::Undefined; 8], 0);
                self.heap.each_in_reaction(&r, &mut |v| {
                    all[n] = v;
                    n += 1;
                });
                all[..n].iter().for_each(|&v| self.keep(v));
                self.react(r, state, v);
            }
        }
    }
    fn has_ordinary_constructor(&mut self, p: ObjId) -> bool {
        // Without own properties, `constructor` is that of the prototype.
        self.heap[p].slots.is_empty() && self.proto_of(p) == Some(self.p(P::Promise))
    }

    fn react(&mut self, r: Reaction, state: PromiseState, v: Value) {
        let ok = state == PromiseState::Fulfilled;
        match r {
            Reaction::Forward(p) => {
                if ok {
                    self.resolve_promise(p, v);
                } else {
                    self.reject_promise(p, v);
                }
            }
            Reaction::Await(c) => self.continue_coroutine(c, if ok { Resume::Next } else { Resume::Throw }, v),
            Reaction::Then { fulfilled, rejected, promise, resolve, reject } => {
                let handler = if ok { fulfilled } else { rejected };
                let result = if self.is_callable(handler) {
                    self.call(handler, Value::Undefined, &[v])
                } else if ok {
                    Ok(v)
                } else {
                    Err(v)
                };
                let Value::Obj(p) = promise else { return };
                if resolve.is_empty() {
                    match result {
                        Ok(v) => self.resolve_promise(p, v),
                        Err(e) => self.reject_promise(p, e),
                    }
                    return;
                }
                let done = match result {
                    Ok(v) => self.call(resolve, Value::Undefined, &[v]),
                    Err(e) => self.call(reject, Value::Undefined, &[e]),
                };
                if let Err(e) = done {
                    self.uncaught.push(e);
                }
            }
        }
    }

    // ---- generators and async functions -------------------------------

    pub(crate) fn coroutine(&mut self, c: ObjId) -> Option<&mut Coroutine> {
        match &mut self.heap[c].kind {
            Kind::Coroutine(c) => Some(c),
            _ => None,
        }
    }

    /// Moves the running frame into a coroutine object, creating it if the
    /// frame does not have one.
    pub(crate) fn suspend(&mut self, pc: usize, dst: u16, wait: Wait) -> ObjId {
        let Some(f) = self.frames.pop() else { return self.global };
        let range = f.base - 2..f.base + f.code.nregs as usize;
        let tries = self.tries.split_off(f.tries);
        self.heap.allocated += range.len() * 16;
        let state = GenState::Suspended;
        if let Some(id) = f.coroutine {
            if let Kind::Coroutine(c) = &mut self.heap[id].kind {
                // The room is still there from the last time.
                c.regs.clear();
                c.regs.extend_from_slice(&self.stack[range]);
                (c.state, c.pc, c.env, c.tries) = (state, pc, f.env, tries);
                (c.dst, c.wait) = (dst, wait);
            }
            return id;
        }
        let is_async_generator = f.code.is_async && f.code.is_generator;
        let c = Coroutine {
            state: if wait == Wait::Start { GenState::Start } else { state },
            code: Some(f.code.clone()),
            pc,
            regs: self.stack[range].to_vec(),
            env: f.env,
            func: f.func,
            new_target: f.new_target,
            tries,
            dst,
            promise: f.promise,
            queue: VecDeque::new(),
            is_async_generator,
            wait,
        };
        if wait != Wait::Start {
            return self.new_with(None, Kind::Coroutine(Box::new(c)));
        }
        let default = if is_async_generator { P::AsyncGenerator } else { P::Generator };
        // Getting the prototype can run code only if it was redefined as an
        // accessor, which functions do not allow.
        let proto = self.proto_from(Value::Obj(f.func), default).unwrap_or(self.p(default));
        self.new_with(Some(proto), Kind::Coroutine(Box::new(c)))
    }

    /// Continues a coroutine until it is suspended again or ends.
    pub(crate) fn resume(&mut self, id: ObjId, how: Resume, v: Value) -> Res {
        if !self.parked.is_empty() {
            if let Some(r) = self.coroutine(id).map(|c| c.func).and_then(|f| self.other_realm(f, Value::Undefined)) {
                self.held.extend([self.realm, r]);
                let before = self.switch(r);
                let r = self.resume_here(id, how, v);
                self.switch(before);
                self.held.truncate(self.held.len() - 2);
                return r;
            }
        }
        self.resume_here(id, how, v)
    }
    fn resume_here(&mut self, id: ObjId, how: Resume, v: Value) -> Res {
        self.check_stack()?;
        let at = self.top;
        let tries = self.tries.len();
        let Some(c) = self.coroutine(id) else { return Ok(Value::Undefined) };
        let Some(code) = c.code.clone() else { return Ok(Value::Undefined) };
        c.state = GenState::Running;
        let regs = std::mem::take(&mut c.regs);
        let entries = std::mem::take(&mut c.tries);
        let (pc, env, func, new_target, promise, dst, wait) = (c.pc, c.env, c.func, c.new_target, c.promise, c.dst, c.wait);
        if at + regs.len() + 1024 > STACK || self.frames.len() >= MAX_FRAMES {
            if let Some(c) = self.coroutine(id) {
                (c.regs, c.tries, c.state) = (regs, entries, GenState::Suspended);
            }
            return Err(self.stack_overflow());
        }
        self.stack[at..at + regs.len()].copy_from_slice(&regs);
        self.top = at + regs.len();
        if let Some(c) = self.coroutine(id) {
            c.regs = regs;
            c.regs.clear();
        }
        self.tries.extend(entries);
        let base = at + 2;
        let saved = (self.callee, self.new_target, self.pc);
        self.push_frame(Frame {
            code,
            pc,
            base,
            env,
            func,
            new_target,
            tries,
            coroutine: Some(id),
            promise,
            ret: NO_REG,
            entry: true,
            construct: false,
            plain: false,
            back: 0,
        });
        let mut error = None;
        let d = base + dst as usize;
        match (wait, how) {
            (Wait::Start, _) => {}
            (Wait::Await | Wait::Yield, Resume::Throw) => error = Some(v),
            (Wait::Await, _) => self.stack[d] = v,
            (Wait::Yield | Wait::Raw, _) => {
                self.stack[d] = v;
                self.stack[d + 1] = Value::Num(how as u8 as f64);
            }
        }
        self.pc = pc.saturating_sub(1);
        let r = self.run(error);
        self.top = at;
        (self.callee, self.new_target, self.pc) = saved;
        let (Ok(v) | Err(v)) = r;
        self.keep(v);
        r
    }

    pub(crate) fn finish(&mut self, id: ObjId) {
        if let Some(c) = self.coroutine(id) {
            c.state = GenState::Done;
            (c.regs, c.tries, c.code, c.env) = (Vec::new(), Vec::new(), None, NO_ENV);
        }
    }

    /// Called when a promise that a coroutine waited for is settled.
    fn continue_coroutine(&mut self, id: ObjId, how: Resume, v: Value) {
        let Some(c) = self.coroutine(id) else { return };
        let queued = c.is_async_generator;
        if c.state == GenState::Finishing {
            c.state = GenState::Done;
            self.answer(id, if how == Resume::Throw { Err(v) } else { Ok((v, true)) });
        } else if let Err(e) = self.resume(id, how, v) {
            self.uncaught.push(e);
        }
        if queued {
            self.serve(id);
        }
    }

    /// Settles the promise of the oldest call of an async generator.
    pub(crate) fn answer(&mut self, id: ObjId, r: Res<(Value, bool)>) {
        let Some((_, _, p)) = self.coroutine(id).and_then(|c| c.queue.pop_front()) else { return };
        self.keep(Value::Obj(p));
        match r {
            Ok((v, done)) => {
                let o = self.iter_result(v, done);
                self.resolve_promise(p, o);
            }
            Err(e) => self.reject_promise(p, e),
        }
    }

    /// Works through the calls that wait for an async generator.
    pub(crate) fn serve(&mut self, id: ObjId) {
        loop {
            let Some(c) = self.coroutine(id) else { return };
            let Some(&(how, v, _)) = c.queue.front() else { return };
            match c.state {
                GenState::Running | GenState::Finishing => return,
                GenState::Suspended if c.wait == Wait::Await => return,
                GenState::Start if how != Resume::Next => self.finish(id),
                GenState::Start | GenState::Suspended => {
                    if let Err(e) = self.resume(id, how, v) {
                        self.uncaught.push(e);
                    }
                }
                GenState::Done => match how {
                    Resume::Next => self.answer(id, Ok((Value::Undefined, true))),
                    Resume::Throw => self.answer(id, Err(v)),
                    Resume::Return => {
                        c.state = GenState::Finishing;
                        match self.promise_for(v) {
                            Ok(p) => self.add_reaction(p, Reaction::Await(id)),
                            Err(e) => {
                                if let Some(c) = self.coroutine(id) {
                                    c.state = GenState::Done;
                                }
                                self.answer(id, Err(e));
                            }
                        }
                    }
                },
            }
        }
    }

    pub fn iter_result(&mut self, v: Value, done: bool) -> Value {
        let o = self.new_object();
        self.put_data(o, a::VALUE, v);
        self.put_data(o, a::DONE, done);
        Value::Obj(o)
    }

    // ---- the embedder's objects ---------------------------------------

    pub(crate) fn host_get_own(&mut self, o: ObjId, k: PropKey) -> Res<Option<Prop>> {
        self.hooks.get_own.map_or(Ok(None), |f| f(self, o, k))
    }
    pub(crate) fn host_set(&mut self, o: ObjId, k: PropKey, v: Value) -> Res<Option<bool>> {
        self.hooks.set.map_or(Ok(None), |f| f(self, o, k, v))
    }
    pub(crate) fn host_define(&mut self, o: ObjId, k: PropKey, d: &crate::object::Desc) -> Res<Option<bool>> {
        if let Some(r) = self.hooks.define.map_or(Ok(None), |f| f(self, o, k, d))? {
            return Ok(Some(r));
        }
        match d.value {
            Some(v) => self.host_set(o, k, v),
            None => Ok(None),
        }
    }
    pub(crate) fn host_delete(&mut self, o: ObjId, k: PropKey) -> Res<Option<bool>> {
        self.hooks.delete.map_or(Ok(None), |f| f(self, o, k))
    }
    pub(crate) fn host_own_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        self.hooks.own_keys.map_or(Ok(Vec::new()), |f| f(self, o))
    }
}

impl Default for Vm {
    fn default() -> Self {
        Vm::new()
    }
}

/// The `i`th argument, or `undefined`.
#[inline]
pub fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::Undefined)
}

#[inline(never)]
fn stack_address() -> usize {
    let x = Cell::new(0u8);
    std::hint::black_box(&x) as *const _ as usize
}

/// Source code as Rust can hold it. Lone surrogates, which can only occur in
/// string literals and comments of generated code, are lost.
fn source_text(s: &Str) -> String {
    s.to_string()
}

fn empty_program(body: Vec<Stmt>) -> Func {
    Func {
        name: None,
        params: Vec::new(),
        rest: None,
        body: RefCell::new(body),
        body_at: 0,
        dropped: Cell::new(false),
        eager: true,
        trimmed: Cell::new(false),
        kind: FuncKind::Normal,
        is_async: false,
        is_generator: false,
        strict: false,
        self_name: false,
        start: 0,
        end: 0,
        scope: Cell::new(NO_SCOPE),
        body_scope: Cell::new(NO_SCOPE),
        code: OnceCell::new(),
    }
}

fn seed() -> [u64; 2] {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let one = || RandomState::new().build_hasher().finish() | 1;
    [one(), one()]
}

/// Whether a scope belongs to a function that is not just arrow functions.
fn in_function(tree: &Rc<ScopeTree>, scope: ScopeId) -> bool {
    let (mut tree, mut id) = (tree.clone(), scope);
    loop {
        while id != NO_SCOPE {
            let s = tree.scope(id);
            if s.kind == ScopeKind::Function {
                return true;
            }
            id = s.parent;
        }
        let Some((t, s)) = tree.outer.clone() else { return false };
        (tree, id) = (t, s);
    }
}
