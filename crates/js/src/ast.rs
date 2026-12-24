//! The syntax tree.

use crate::atoms::Atom;
use crate::code::Code;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    Shl,
    Shr,
    UShr,
    And,
    Or,
    Xor,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    In,
    InstanceOf,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogicalOp {
    And,
    Or,
    Nullish,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnaryOp {
    Neg,
    Plus,
    Not,
    BitNot,
    TypeOf,
    Void,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssignOp {
    Plain,
    Bin(BinOp),
    Logical(LogicalOp),
}

#[derive(Debug)]
pub enum Expr {
    Num(f64),
    Str(Atom),
    BigInt(Atom),
    Regex(Atom, Atom),
    Bool(bool),
    Null,
    This(u32),
    Ident(Atom, u32),
    Template(Box<(Vec<Atom>, Vec<Expr>)>),
    TaggedTemplate(Box<Tagged>),
    /// Holes are `None`. Elements can be `Spread`.
    Array(Vec<Option<Expr>>),
    Object(Vec<Prop>),
    Func(Rc<Func>),
    Class(Box<Class>),
    Unary(UnaryOp, Box<Expr>),
    Update { dec: bool, prefix: bool, target: Box<Expr>, pos: u32 },
    Binary(BinOp, Box<(Expr, Expr)>, u32),
    Logical(LogicalOp, Box<(Expr, Expr)>),
    Assign(AssignOp, Box<(Pat, Expr)>, u32),
    Cond(Box<(Expr, Expr, Expr)>),
    /// `optional` marks the link after `?.` in a chain.
    Call { callee: Box<Expr>, args: Box<[Expr]>, optional: bool, pos: u32 },
    New { callee: Box<Expr>, args: Box<[Expr]>, pos: u32 },
    Member { obj: Box<Expr>, name: Atom, optional: bool, pos: u32 },
    Index { obj: Box<Expr>, key: Box<Expr>, optional: bool, pos: u32 },
    Private { obj: Box<Expr>, name: Atom, optional: bool, pos: u32 },
    PrivateIn(Atom, Box<Expr>, u32),
    SuperMember(Atom, u32),
    SuperIndex(Box<Expr>, u32),
    SuperCall(Vec<Expr>, u32),
    /// The extent that a failed `?.` skips.
    Chain(Box<Expr>),
    Seq(Vec<Expr>),
    Spread(Box<Expr>),
    Yield { arg: Option<Box<Expr>>, delegate: bool },
    Await(Box<Expr>),
    NewTarget,
    ImportMeta,
    Import(Box<(Expr, Option<Expr>)>, Phase),
    Paren(Box<Expr>),
}

#[derive(Debug)]
pub struct Tagged {
    pub tag: Expr,
    pub cooked: Vec<Option<Atom>>,
    pub raw: Vec<Atom>,
    pub args: Vec<Expr>,
    pub pos: u32,
}

#[derive(Debug)]
pub enum PropName {
    Static(Atom),
    Num(f64),
    Computed(Box<Expr>),
    Private(Atom),
}

#[derive(Debug)]
pub enum Prop {
    Init(PropName, Expr),
    /// `{a}`, or `{a = 1}`, which is only valid when it becomes a pattern.
    Shorthand(Atom, u32, Option<Expr>),
    /// `__proto__: value`
    Proto(Expr),
    Method(PropName, Rc<Func>),
    Getter(PropName, Rc<Func>),
    Setter(PropName, Rc<Func>),
    Spread(Expr),
}

#[derive(Debug)]
pub enum Pat {
    Ident(Atom, u32),
    /// A member expression that is assigned to.
    Expr(Box<Expr>),
    Array(Vec<Option<Elem>>, Option<Box<Pat>>),
    Object(Vec<(PropName, Elem)>, Option<Box<Pat>>),
}

#[derive(Debug)]
pub struct Elem {
    pub pat: Pat,
    pub init: Option<Expr>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FuncKind {
    Normal,
    Arrow,
    Method,
    Getter,
    Setter,
    Constructor,
    DerivedConstructor,
    /// The body of a class field initialiser or static block.
    ClassInit,
}

pub type ScopeId = u32;
pub const NO_SCOPE: ScopeId = u32::MAX;

pub struct Func {
    pub name: Option<Atom>,
    pub params: Vec<Elem>,
    pub rest: Option<Pat>,
    /// Empty while `dropped` is set.
    pub body: RefCell<Vec<Stmt>>,
    /// Where the body can be parsed again from, or 0.
    pub body_at: u32,
    pub dropped: Cell<bool>,
    /// It is probably called right where it is written.
    pub eager: bool,
    /// The functions inside have been seen by `Vm::trim`.
    pub trimmed: Cell<bool>,
    pub kind: FuncKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    /// A function expression whose own name is in scope inside it.
    pub self_name: bool,
    /// Source range, for `toString`.
    pub start: u32,
    pub end: u32,
    /// Scope of the parameters, and of the body when that is separate.
    pub scope: Cell<ScopeId>,
    pub body_scope: Cell<ScopeId>,
    pub code: OnceCell<Rc<Code>>,
}

impl std::fmt::Debug for Func {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Func({}..{}, {:?})", self.start, self.end, self.kind)
    }
}

impl Func {
    /// Frees the syntax tree of the body, if it can be made again.
    pub fn drop_body(&self) {
        if self.body_at != 0 && !self.dropped.replace(true) {
            self.body.take();
        }
    }
    pub fn is_simple(&self) -> bool {
        self.rest.is_none() && self.params.iter().all(|p| p.init.is_none() && matches!(p.pat, Pat::Ident(..)))
    }
    /// The value of the function's `length`.
    pub fn length(&self) -> usize {
        self.params.iter().take_while(|p| p.init.is_none()).count()
    }
    /// Whether defaults or computed keys in the parameters can run code.
    pub fn has_param_exprs(&self) -> bool {
        fn pat(p: &Pat) -> bool {
            match p {
                Pat::Ident(..) => false,
                Pat::Expr(_) => true,
                Pat::Array(items, rest) => items.iter().flatten().any(elem) || rest.as_ref().is_some_and(|r| pat(r)),
                Pat::Object(props, rest) => {
                    props.iter().any(|(k, e)| matches!(k, PropName::Computed(_)) || elem(e))
                        || rest.as_ref().is_some_and(|r| pat(r))
                }
            }
        }
        fn elem(e: &Elem) -> bool {
            e.init.is_some() || pat(&e.pat)
        }
        self.params.iter().any(elem) || self.rest.as_ref().is_some_and(pat)
    }
}

#[derive(Debug)]
pub struct Class {
    pub name: Option<Atom>,
    pub parent: Option<Expr>,
    pub constructor: Option<Rc<Func>>,
    pub members: Vec<Member>,
    pub start: u32,
    pub end: u32,
    pub scope: Cell<ScopeId>,
}

#[derive(Debug)]
pub struct Member {
    pub is_static: bool,
    pub name: PropName,
    pub kind: MemberKind,
}

#[derive(Debug)]
pub enum MemberKind {
    Method(Rc<Func>),
    Getter(Rc<Func>),
    Setter(Rc<Func>),
    /// A field, whose initialiser is a function returning the value.
    Field(Option<Rc<Func>>),
    /// `accessor name = value`
    Accessor(Option<Rc<Func>>),
    Block(Rc<Func>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VarKind {
    Var,
    Let,
    Const,
    Using,
    AwaitUsing,
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub scope: Cell<ScopeId>,
}

#[derive(Debug)]
pub enum ForInit {
    None,
    Expr(Expr),
    Var(VarKind, Vec<(Pat, Option<Expr>)>),
}

#[derive(Debug)]
pub enum ForHead {
    /// The initialiser is a relic of sloppy mode: `for (var a = 1 in b)`.
    Var(VarKind, Pat, Option<Expr>),
    Pat(Pat),
}

#[derive(Debug)]
pub struct ForEach {
    pub head: ForHead,
    pub object: Expr,
    pub body: Stmt,
    /// `for`-`of` instead of `for`-`in`.
    pub of: bool,
    pub is_await: bool,
    pub scope: Cell<ScopeId>,
    /// Holds the loop variables, uninitialised, while `object` is evaluated.
    pub head_scope: Cell<ScopeId>,
}

#[derive(Debug)]
pub struct ForLoop {
    pub init: ForInit,
    pub test: Option<Expr>,
    pub update: Option<Expr>,
    pub body: Stmt,
    pub scope: Cell<ScopeId>,
}

#[derive(Debug)]
pub struct Try {
    pub block: Block,
    pub param: Option<Pat>,
    pub handler: Option<Block>,
    pub param_scope: Cell<ScopeId>,
    pub finalizer: Option<Block>,
}

#[derive(Debug)]
pub struct Switch {
    pub on: Expr,
    pub cases: Vec<(Option<Expr>, Vec<Stmt>)>,
    pub scope: Cell<ScopeId>,
}

/// Kept small, as scripts have a great many of these.
#[derive(Debug)]
pub enum Stmt {
    Empty,
    Expr(Expr),
    Var(VarKind, Vec<(Pat, Option<Expr>)>),
    Func(Rc<Func>),
    Class(Box<Class>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For(Box<ForLoop>),
    ForEach(Box<ForEach>),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<Atom>),
    Continue(Option<Atom>),
    Throw(Expr, u32),
    Try(Box<Try>),
    Switch(Box<Switch>),
    Labeled(Atom, Box<Stmt>),
    Block(Block),
    With(Expr, Box<Stmt>, Cell<ScopeId>),
    Debugger,
    Import(Box<ImportDecl>),
    Export(Box<ExportDecl>),
}

/// How far an import goes: to the module's source, to a namespace that runs
/// it when needed, or all the way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Source,
    Defer,
    Evaluation,
}

/// A module specifier and the value of its `type` attribute.
pub type Request = (Atom, Atom);

#[derive(Debug)]
pub struct ImportDecl {
    pub from: Request,
    pub phase: Phase,
    /// Imported name (`*` for the namespace) and local name.
    pub names: Vec<(Atom, Atom)>,
}

#[derive(Debug)]
pub enum ExportDecl {
    /// Local or imported name, and exported name.
    Names(Vec<(Atom, Atom)>, Option<Request>),
    /// `export * from`, or `export * as name from`.
    All(Option<Atom>, Request),
    Decl(Box<Stmt>),
    Default(Expr),
    /// `export default function` or `class`; the name is `*default*` if absent.
    DefaultDecl(Box<Stmt>),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scripts have a great many of these.
    #[test]
    fn nodes_are_small() {
        use std::mem::size_of;
        println!("{} {}", size_of::<Pat>(), size_of::<Prop>());
        assert!(size_of::<Expr>() <= 40 && size_of::<Stmt>() <= 64, "{} {}", size_of::<Expr>(), size_of::<Stmt>());
    }
}
