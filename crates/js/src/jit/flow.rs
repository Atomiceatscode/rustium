//! Finds out where registers hold numbers.

use crate::code::*;

/// Registers with a higher number are never known.
const MOST: usize = 256;

/// A set of registers.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Set([u64; MOST / 64]);

impl Set {
    const ALL: Set = Set([u64::MAX; MOST / 64]);
    pub fn has(&self, r: Reg) -> bool {
        (r as usize) < MOST && self.0[r as usize / 64] >> (r % 64) & 1 != 0
    }
    pub fn set(&mut self, r: Reg, on: bool) {
        if (r as usize) < MOST {
            let bit = 1 << (r % 64);
            let word = &mut self.0[r as usize / 64];
            *word = if on { *word | bit } else { *word & !bit };
        }
    }
    fn meet(&mut self, o: &Set) -> bool {
        let old = *self;
        self.0.iter_mut().zip(o.0).for_each(|(a, b)| *a &= b);
        *self != old
    }
    pub fn iter(&self) -> impl Iterator<Item = Reg> + '_ {
        (0..MOST as u16).filter(|&r| self.has(r))
    }
}

/// What an instruction does to what is known, if it takes the fast way.
#[derive(Default)]
struct Facts {
    /// These were found to be numbers.
    learn: [Option<Reg>; 2],
    /// What it writes, and whether that is a number.
    write: Option<(Reg, bool)>,
    /// How many registers it writes from there on.
    more: u16,
}

/// Where an instruction can go besides the next one, and whether it can go
/// there.
pub fn target(op: &Op) -> (Option<u32>, bool) {
    match *op {
        Op::Jump { to } | Op::Loop { to } => (Some(to), false),
        Op::JTrue { to, .. }
        | Op::JFalse { to, .. }
        | Op::JNullish { to, .. }
        | Op::JNotNullish { to, .. }
        | Op::JUndef { to, .. }
        | Op::JNotUndef { to, .. }
        | Op::JNotInt { to, .. }
        | Op::JLt { to, .. }
        | Op::JNotLt { to, .. }
        | Op::JLe { to, .. }
        | Op::JNotLe { to, .. }
        | Op::JGt { to, .. }
        | Op::JNotGt { to, .. }
        | Op::JGe { to, .. }
        | Op::JNotGe { to, .. }
        | Op::JStrictEq { to, .. }
        | Op::JStrictNe { to, .. }
        | Op::JumpAny { to }
        | Op::IterNext { to, .. }
        | Op::Unpack { to, .. }
        | Op::IterResult { to, .. }
        | Op::ForInNext { to, .. }
        | Op::Dispose { to, .. } => (Some(to), true),
        Op::Return { .. } | Op::Throw { .. } | Op::ThrowType { .. } | Op::ThrowRef | Op::ThrowConst { .. } => (None, false),
        _ => (None, true),
    }
}

fn facts(op: &Op) -> Facts {
    let f = |learn: [Option<Reg>; 2], write: Option<(Reg, bool)>| Facts { learn, write, more: 1 };
    let other = |d: Reg| f([None; 2], Some((d, false)));
    match *op {
        Op::Int { d, .. } | Op::Num { d, .. } => f([None; 2], Some((d, true))),
        Op::Sub { d, a, b }
        | Op::Mul { d, a, b }
        | Op::Div { d, a, b }
        | Op::Mod { d, a, b }
        | Op::Add { d, a, b }
        | Op::Shl { d, a, b }
        | Op::Shr { d, a, b }
        | Op::UShr { d, a, b }
        | Op::And { d, a, b }
        | Op::Or { d, a, b }
        | Op::Xor { d, a, b } => f([Some(a), Some(b)], Some((d, true))),
        Op::Exp { d, .. } | Op::Plus { d, .. } => f([None; 2], Some((d, true))),
        Op::Quick { d, num, .. } => f([None; 2], Some((d, num))),
        Op::Lt { d, a, b } | Op::Gt { d, a, b } | Op::Le { d, a, b } | Op::Ge { d, a, b } => f([Some(a), Some(b)], Some((d, false))),
        Op::AddInt { d, a: s, .. } | Op::Inc { d, s } | Op::Dec { d, s } | Op::ToNumeric { d, s } | Op::Neg { d, s } | Op::BitNot { d, s } => {
            f([Some(s), None], Some((d, true)))
        }
        Op::JLt { a, b, .. }
        | Op::JNotLt { a, b, .. }
        | Op::JLe { a, b, .. }
        | Op::JNotLe { a, b, .. }
        | Op::JGt { a, b, .. }
        | Op::JNotGt { a, b, .. }
        | Op::JGe { a, b, .. }
        | Op::JNotGe { a, b, .. } => f([Some(a), Some(b)], None),
        Op::Iter { d, .. } => Facts { write: Some((d, false)), more: 3, ..Facts::default() },
        Op::Unpack { d, n, .. } => Facts { write: Some((d, false)), more: n as u16, ..Facts::default() },
        Op::IterNext { it, d, .. } | Op::IterResult { it, d, .. } => Facts { write: Some((it.min(d), false)), more: it.abs_diff(d) + 3, ..Facts::default() },
        Op::Yield { d, .. } | Op::YieldRaw { d, .. } | Op::Class { d, .. } | Op::Dispose { d, .. } | Op::Delegate { d, .. } => {
            Facts { write: Some((d, false)), more: 2, ..Facts::default() }
        }
        Op::Undef { d }
        | Op::Null { d }
        | Op::Empty { d }
        | Op::Bool { d, .. }
        | Op::Str { d, .. }
        | Op::Big { d, .. }
        | Op::This { d }
        | Op::NewTarget { d }
        | Op::Callee { d }
        | Op::ImportMeta { d }
        | Op::GetEnv { d, .. }
        | Op::GetEnvChecked { d, .. }
        | Op::GetImport { d, .. }
        | Op::GetGlobal { d, .. }
        | Op::GetGlobalOr { d, .. }
        | Op::DeleteGlobal { d, .. }
        | Op::DynFind { d, .. }
        | Op::GetDyn { d, .. }
        | Op::AddAny { d, .. }
        | Op::BinAny { d }
        | Op::Eq { d, .. }
        | Op::Ne { d, .. }
        | Op::StrictEq { d, .. }
        | Op::StrictNe { d, .. }
        | Op::In { d, .. }
        | Op::InstanceOf { d, .. }
        | Op::ToStr { d, .. }
        | Op::ToPart { s: d, .. }
        | Op::Join { d, .. }
        | Op::ToKey { d, .. }
        | Op::Not { d, .. }
        | Op::TypeOf { d, .. }
        | Op::TypeIs { d, .. }
        | Op::GetProp { d, .. }
        | Op::GetElem { d, .. }
        | Op::DeleteProp { d, .. }
        | Op::DeleteElem { d, .. }
        | Op::SuperGet { d, .. }
        | Op::GetPrivate { d, .. }
        | Op::HasPrivate { d, .. }
        | Op::NewPrivate { d, .. }
        | Op::Object { d }
        | Op::Array { d, .. }
        | Op::ArrayOf { d, .. }
        | Op::RestProps { d, .. }
        | Op::Closure { d, .. }
        | Op::Regex { d, .. }
        | Op::Template { d, .. }
        | Op::Call { d, .. }
        | Op::CallSpread { d, .. }
        | Op::New { d, .. }
        | Op::NewSpread { d, .. }
        | Op::Super { d, .. }
        | Op::SuperSpread { d, .. }
        | Op::CallEval { d, .. }
        | Op::Import { d, .. }
        | Op::Disposer { d }
        | Op::IterCall { d, .. }
        | Op::IterReturn { d, .. }
        | Op::IterRest { d, .. }
        | Op::ForIn { d, .. }
        | Op::ForInNext { d, .. }
        | Op::Await { d, .. } => other(d),
        _ => Facts::default(),
    }
}

/// What is known after an instruction.
pub fn after(op: &Op, mut known: Set) -> Set {
    if let Op::Move { d, s } = *op {
        known.set(d, known.has(s));
        return known;
    }
    let f = facts(op);
    f.learn.iter().flatten().for_each(|&r| known.set(r, true));
    // The registers of the called function begin with the arguments.
    if let Op::Call { f, .. } | Op::CallSpread { f, .. } | Op::New { f, .. } | Op::Super { f, .. } | Op::Quick { f, .. } = *op {
        (f..MOST as u16).for_each(|r| known.set(r, false));
    }
    if let Some((d, num)) = f.write {
        (0..f.more).for_each(|i| known.set(d + i, num));
    }
    known
}

/// The registers known to be numbers before each instruction.
pub fn numbers(ops: &[Op]) -> Vec<Set> {
    spread(ops, after)
}

/// Those that are integers of 32 bits if they are numbers.
pub fn small(ops: &[Op]) -> Vec<Set> {
    spread(ops, small_after)
}
pub fn small_after(op: &Op, mut small: Set) -> Set {
    if let Op::Move { d, s } = *op {
        small.set(d, small.has(s));
        return small;
    }
    forget(op, |r| small.set(r, false));
    if let Op::Int { d, .. }
    | Op::Shl { d, .. }
    | Op::Shr { d, .. }
    | Op::And { d, .. }
    | Op::Or { d, .. }
    | Op::Xor { d, .. }
    | Op::BitNot { d, .. } = *op
    {
        small.set(d, true);
    }
    small
}

/// The registers an instruction writes.
pub fn forget(op: &Op, mut f: impl FnMut(Reg)) {
    if let Op::Move { d, .. } = *op {
        return f(d);
    }
    if let Op::Call { f: first, .. } | Op::CallSpread { f: first, .. } | Op::New { f: first, .. } | Op::Super { f: first, .. } | Op::Quick { f: first, .. } = *op {
        (first..MOST as u16).for_each(&mut f);
    }
    let facts = facts(op);
    if let Some((d, _)) = facts.write {
        (0..facts.more).for_each(|i| f(d + i));
    }
}

/// Where something else than the instruction before leads to.
pub fn joins(ops: &[Op]) -> Vec<bool> {
    let mut joins = vec![false; ops.len() + 1];
    joins[0] = true;
    for (i, op) in ops.iter().enumerate() {
        let (to, next) = target(op);
        if let Op::Try { to, .. } = op {
            joins[*to as usize] = true;
        }
        if let Some(to) = to {
            joins[to as usize] = true;
        }
        joins[i + 1] |= !next;
    }
    joins
}

/// Whether the integer that instruction `i` writes to `d` gets used as one
/// soon.
pub fn wanted(ops: &[Op], joins: &[bool], i: usize, d: Reg, deep: u8) -> bool {
    for j in i + 1..ops.len().min(i + 24) {
        if joins[j] {
            return false;
        }
        match ops[j] {
            Op::Shl { a, b, .. }
            | Op::Shr { a, b, .. }
            | Op::UShr { a, b, .. }
            | Op::And { a, b, .. }
            | Op::Or { a, b, .. }
            | Op::Xor { a, b, .. }
            | Op::Mod { a, b, .. }
                if a == d || b == d =>
            {
                return true
            }
            Op::BitNot { s, .. } if s == d => return true,
            Op::GetElem { k, .. } | Op::SetElem { k, .. } if k == d => return true,
            Op::Add { d: to, a, b } | Op::Sub { d: to, a, b } | Op::Mul { d: to, a, b } if deep > 0 && (a == d || b == d) => {
                if wanted(ops, joins, j, to, deep - 1) {
                    return true;
                }
            }
            Op::AddInt { d: to, a: s, .. } | Op::Inc { d: to, s } | Op::Dec { d: to, s } | Op::Move { d: to, s } if deep > 0 && s == d => {
                if wanted(ops, joins, j, to, deep - 1) {
                    return true;
                }
            }
            _ => {}
        }
        let mut gone = false;
        forget(&ops[j], |r| gone |= r == d);
        if gone {
            return false;
        }
    }
    false
}

/// What holds before each instruction, by what each one does to that.
fn spread(ops: &[Op], after: impl Fn(&Op, Set) -> Set) -> Vec<Set> {
    let mut known = vec![Set::ALL; ops.len()];
    let mut seen = vec![false; ops.len()];
    let mut todo = vec![0usize];
    known[0] = Set::default();
    // The interpreter goes to handlers of exceptions.
    for op in ops {
        if let Op::Try { to, .. } = op {
            known[*to as usize] = Set::default();
            todo.push(*to as usize);
        }
    }
    while let Some(mut i) = todo.pop() {
        loop {
            seen[i] = true;
            let out = after(&ops[i], known[i]);
            let (to, next) = target(&ops[i]);
            if let Some(to) = to {
                let to = to as usize;
                if known[to].meet(&out) || !seen[to] {
                    todo.push(to);
                }
            }
            if !next || i + 1 >= ops.len() || !(known[i + 1].meet(&out) || !seen[i + 1]) {
                break;
            }
            i += 1;
        }
    }
    for (k, s) in known.iter_mut().zip(seen) {
        if !s {
            *k = Set::default();
        }
    }
    known
}

/// The registers most worth keeping in the processor, by how often they are
/// used as numbers in loops.
pub fn homes(ops: &[Op], known: &[Set], most: usize) -> Vec<Reg> {
    let mut depth = vec![0u8; ops.len()];
    for (i, op) in ops.iter().enumerate() {
        if let Op::Loop { to } = op {
            depth[*to as usize..=i].iter_mut().for_each(|d| *d = (*d + 1).min(6));
        }
    }
    let mut uses = vec![0u64; MOST];
    for (i, op) in ops.iter().enumerate() {
        let f = facts(op);
        let weight = 1u64 << (3 * depth[i]);
        let mut count = |r: Reg| {
            if (r as usize) < MOST {
                uses[r as usize] += weight;
            }
        };
        f.learn.iter().flatten().for_each(|&r| count(r));
        if let Some((d, true)) = f.write {
            count(d);
        }
        if let Op::Move { d, s } = *op {
            if known[i].has(s) {
                count(d);
                count(s);
            }
        }
    }
    let mut order: Vec<Reg> = (0..MOST as u16).filter(|&r| uses[r as usize] > 0).collect();
    order.sort_by_key(|&r| std::cmp::Reverse(uses[r as usize]));
    order.truncate(most);
    order
}
