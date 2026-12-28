//! Interned strings, used as identifiers and property names.

use crate::string::{FastMap, Str};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Atom(pub u32);

pub struct Atoms {
    names: Vec<Str>,
    map: FastMap<Str, Atom>,
    /// Where short names that programs put together were found last.
    recent: Box<[Atom; 1024]>,
}

impl Default for Atoms {
    fn default() -> Self {
        let mut a = Atoms { names: Vec::new(), map: FastMap::default(), recent: Box::new([Atom(0); 1024]) };
        for s in WELL_KNOWN {
            a.intern(s);
        }
        assert_eq!(a.names.len(), WELL_KNOWN.len(), "duplicate well-known atom");
        a
    }
}

impl Atoms {
    pub fn intern(&mut self, s: &str) -> Atom {
        self.add(s.into())
    }
    pub fn add(&mut self, s: Str) -> Atom {
        if let Some(&a) = self.map.get(&s) {
            return a;
        }
        let a = Atom(self.names.len() as u32);
        self.names.push(s.clone());
        self.map.insert(s, a);
        a
    }
    /// The same for a few Latin-1 characters.
    pub fn add_narrow(&mut self, s: &[u8]) -> Atom {
        let h = s.iter().fold(0u32, |h, &c| (h ^ c as u32).wrapping_mul(0x0100_0193));
        let at = (h ^ (h >> 15)) as usize % 1024;
        let known = self.recent[at];
        if matches!(self.get(known), Str::Narrow(n) if **n == *s) {
            return known;
        }
        let a = self.add(Str::Narrow(s.into()));
        self.recent[at] = a;
        a
    }
    pub fn get(&self, a: Atom) -> &Str {
        &self.names[a.0 as usize]
    }
    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

macro_rules! atoms {
    ($($id:ident $s:expr),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Index { $($id),* }
        $(pub const $id: Atom = Atom(Index::$id as u32);)*
        const WELL_KNOWN: &[&str] = &[$($s),*];
    };
}

atoms! {
    EMPTY "", BREAK "break", CASE "case", CATCH "catch", CLASS "class", CONST "const", CONTINUE "continue",
    DEBUGGER "debugger", DEFAULT "default", DELETE "delete", DO "do", ELSE "else", ENUM "enum", EXPORT "export",
    EXTENDS "extends", FALSE "false", FINALLY "finally", FOR "for", FUNCTION "function", IF "if", IMPORT "import",
    IN "in", INSTANCEOF "instanceof", NEW "new", NULL "null", RETURN "return", SUPER "super", SWITCH "switch",
    THIS "this", THROW "throw", TRUE "true", TRY "try", TYPEOF "typeof", VAR "var", VOID "void", WHILE "while",
    WITH "with",
    // Reserved in strict mode code. Everything up to `WITH` is always reserved.
    IMPLEMENTS "implements", INTERFACE "interface", LET "let", PACKAGE "package", PRIVATE "private",
    PROTECTED "protected", PUBLIC "public", STATIC "static", YIELD "yield",
    AWAIT "await", ASYNC "async", OF "of", GET "get", SET "set", AS "as", FROM "from", TARGET "target", META "meta",
    ACCESSOR "accessor", ARGUMENTS "arguments", EVAL "eval", UNDEFINED "undefined", NAN "NaN", INFINITY "Infinity",
    USE_STRICT "use strict", CONSTRUCTOR "constructor", PROTOTYPE "prototype", PROTO "__proto__", LENGTH "length",
    NAME "name", VALUE "value", DONE "done", NEXT "next", THEN "then", MESSAGE "message", STACK "stack",
    CAUSE "cause", ERRORS "errors", ERROR "error", SUPPRESSED "suppressed", WRITABLE "writable",
    ENUMERABLE "enumerable", CONFIGURABLE "configurable", TO_STRING "toString", VALUE_OF "valueOf", TO_JSON "toJSON",
    INDEX "index", INPUT "input", GROUPS "groups", INDICES "indices", LAST_INDEX "lastIndex", SOURCE "source",
    FLAGS "flags", EXEC "exec", GLOBAL "global", IGNORE_CASE "ignoreCase", MULTILINE "multiline", DOT_ALL "dotAll",
    UNICODE "unicode", UNICODE_SETS "unicodeSets", STICKY "sticky", HAS_INDICES "hasIndices", RAW "raw",
    CALLEE "callee", CALLER "caller", JOIN "join", RESOLVE "resolve", PROMISE "promise", REJECT "reject",
    STATUS "status", REASON "reason", APPLY "apply", CONSTRUCT "construct", HAS "has", DELETE_PROPERTY "deleteProperty",
    DEFINE_PROPERTY "defineProperty", GET_OWN_PROPERTY_DESCRIPTOR "getOwnPropertyDescriptor", OWN_KEYS "ownKeys",
    GET_PROTOTYPE_OF "getPrototypeOf", SET_PROTOTYPE_OF "setPrototypeOf", IS_EXTENSIBLE "isExtensible",
    PREVENT_EXTENSIONS "preventExtensions", REVOKE "revoke", PROXY "proxy", ADD "add", KEYS "keys", SIZE "size",
    GLOBAL_THIS "globalThis", OBJECT "object", STRING "string", NUMBER "number", BOOLEAN "boolean", SYMBOL "symbol",
    BIGINT "bigint", STAR_DEFAULT "*default*", STAR "*", ANONYMOUS "anonymous", DESCRIPTION "description",
    USING "using", DEFER "defer", OBJECT_TAG "[object Object]", ARRAY_TAG "[object Array]", FUNCTION_TAG "[object Function]",
    // Variables the compiler adds, under names that no program can spell.
    NUMBER_CTOR "Number", P_NEW_TARGET "%new.target", P_CALLEE "%callee",
}

impl Atom {
    /// Words that can never be identifiers.
    pub fn is_reserved(self) -> bool {
        self.0 >= BREAK.0 && self.0 <= WITH.0
    }
    /// Words that strict mode code reserves in addition.
    pub fn is_strict_reserved(self) -> bool {
        self.0 >= IMPLEMENTS.0 && self.0 <= YIELD.0
    }
}
