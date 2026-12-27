/*! The uniformity analysis of WGSL.

This is the analysis that <https://www.w3.org/TR/WGSL/#uniformity> describes: a
graph whose nodes are the values a function computes and the points its control
flow passes. An edge from one to another says that the first can only be uniform
if the second is. Whatever must be uniform and leads to a source of non-uniform
values is an error, and what leads to the function's own parameters or to its
start becomes a demand on those who call it.
*/

use alloc::{vec, vec::Vec};

use super::FunctionError;
use crate::diagnostic_filter::{
    DiagnosticFilterNode, Severity, StandardFilterableTriggeringRule as Rule,
};
use crate::span::{AddSpan as _, Span, WithSpan};
use crate::{BuiltIn, Expression as E, Handle, Statement as S};

type Node = u32;

/// Where values that differ between invocations come from.
const MIXED: Node = 0;
/// Where the function starts.
const START: Node = 1;
/// What must be uniform, by how bad it is when it isn't: error, warning, info.
const DEMANDS: [Node; 3] = [2, 3, 4];

/// What a statement may do next: go on, break, continue or return.
const NEXT: u8 = 1;
const BREAK: u8 = 2;
const CONTINUE: u8 = 4;
const RETURN: u8 = 8;

/// What a value depends on, seen from outside the function.
#[derive(Clone, Debug, Default)]
struct Ties {
    mixed: bool,
    /// The parameters, and what the parameters that are pointers point to.
    params: Vec<bool>,
    contents: Vec<bool>,
}

/// What the callers of a function need to know.
#[derive(Clone, Debug, Default)]
pub(super) struct Summary {
    /// Whether calls have to be in uniform control flow.
    start: [bool; 3],
    /// What has to be uniform.
    needs: [Ties; 3],
    result: Ties,
    /// What each parameter that is a pointer points to afterwards.
    after: Vec<Option<Ties>>,
}

struct Demand {
    target: Node,
    severity: Severity,
    span: Span,
    what: &'static str,
}

struct Walk<'a> {
    fun: &'a crate::Function,
    module: &'a crate::Module,
    others: &'a [Summary],
    edges: Vec<Vec<Node>>,
    /// The nodes of the expressions evaluated so far.
    values: Vec<Option<Node>>,
    params: Vec<Node>,
    /// What the local variables hold here, and then what the parameters point to.
    vars: Vec<Node>,
    flow: Node,
    breaks: Vec<Vec<Vec<Node>>>,
    continues: Vec<Vec<Vec<Node>>>,
    returned: Node,
    after: Vec<Node>,
    demands: Vec<Demand>,
    /// A loop that nothing can leave.
    endless: Option<Span>,
}

/// Where a pointer leads.
enum Root {
    /// An index into `vars`.
    Var(usize),
    Global(Handle<crate::GlobalVariable>),
    Unknown,
}

/// Checks a function, all of whose callees are described by `others`. `stage`
/// is that of an entry point.
pub(super) fn check(
    fun: &crate::Function,
    module: &crate::Module,
    others: &[Summary],
    stage: Option<crate::ShaderStage>,
) -> Result<Summary, WithSpan<FunctionError>> {
    let mut w = Walk {
        fun,
        module,
        others,
        edges: vec![Vec::new(); 5],
        values: vec![None; fun.expressions.len()],
        params: Vec::new(),
        vars: Vec::new(),
        flow: START,
        breaks: Vec::new(),
        continues: Vec::new(),
        returned: START,
        after: Vec::new(),
        demands: Vec::new(),
        endless: None,
    };
    w.returned = w.node(&[]);
    for _ in 0..fun.local_variables.len() {
        let n = w.node(&[]);
        w.vars.push(n);
    }
    for arg in &fun.arguments {
        let from: &[Node] = match stage {
            Some(stage) if !is_uniform(arg, module, stage) => &[MIXED],
            _ => &[],
        };
        let n = w.node(from);
        w.params.push(n);
    }
    let contents: Vec<Node> = fun.arguments.iter().map(|_| w.node(&[])).collect();
    w.vars.extend(&contents);
    w.after = fun.arguments.iter().map(|_| w.node(&[])).collect();
    if w.block(&fun.body) & NEXT != 0 {
        w.leave();
    }
    if let Some(span) = w.endless {
        return Err(FunctionError::EndlessLoop.with_span_static(span, "nothing leaves this loop"));
    }
    w.report()?;

    let pointers = |arg: &crate::FunctionArgument| {
        module.types[arg.ty].inner.pointer_space().is_some()
    };
    let ties = |from: Node| {
        let seen = w.reach(from);
        let of = |nodes: &[Node]| nodes.iter().map(|&n| seen[n as usize]).collect();
        let ties = Ties { mixed: seen[MIXED as usize], params: of(&w.params), contents: of(&contents) };
        (ties, seen[START as usize])
    };
    let needs = DEMANDS.map(ties);
    Ok(Summary {
        start: [needs[0].1, needs[1].1, needs[2].1],
        needs: needs.map(|(ties, _)| ties),
        result: ties(w.returned).0,
        after: fun.arguments.iter().zip(&w.after).map(|(arg, &n)| pointers(arg).then(|| ties(n).0)).collect(),
    })
}

/// Whether an argument of an entry point is the same for all invocations.
fn is_uniform(arg: &crate::FunctionArgument, module: &crate::Module, stage: crate::ShaderStage) -> bool {
    let one = |binding: &Option<crate::Binding>| match *binding {
        Some(crate::Binding::BuiltIn(b)) => match b {
            BuiltIn::WorkGroupId | BuiltIn::NumWorkGroups | BuiltIn::WorkGroupSize | BuiltIn::NumSubgroups => true,
            BuiltIn::SubgroupSize => stage == crate::ShaderStage::Compute,
            _ => false,
        },
        _ => false,
    };
    match module.types[arg.ty].inner {
        crate::TypeInner::Struct { ref members, .. } if arg.binding.is_none() => members.iter().all(|m| one(&m.binding)),
        _ => one(&arg.binding),
    }
}

impl Walk<'_> {
    fn node(&mut self, to: &[Node]) -> Node {
        self.edges.push(to.to_vec());
        self.edges.len() as Node - 1
    }

    fn edge(&mut self, from: Node, to: Node) {
        self.edges[from as usize].push(to);
    }

    fn reach(&self, from: Node) -> Vec<bool> {
        let mut seen = vec![false; self.edges.len()];
        let mut left = vec![from];
        seen[from as usize] = true;
        while let Some(n) = left.pop() {
            for &to in &self.edges[n as usize] {
                if !seen[to as usize] {
                    seen[to as usize] = true;
                    left.push(to);
                }
            }
        }
        seen
    }

    /// Complains about the first demand that isn't met.
    fn report(&self) -> Result<(), WithSpan<FunctionError>> {
        if self.demands.is_empty() {
            return Ok(());
        }
        let mut back = vec![Vec::new(); self.edges.len()];
        for (from, to) in self.edges.iter().enumerate() {
            for &to in to {
                back[to as usize].push(from as Node);
            }
        }
        let mut mixed = vec![false; self.edges.len()];
        let mut left = vec![MIXED];
        mixed[MIXED as usize] = true;
        while let Some(n) = left.pop() {
            for &from in &back[n as usize] {
                if !mixed[from as usize] {
                    mixed[from as usize] = true;
                    left.push(from);
                }
            }
        }
        for d in self.demands.iter().filter(|d| mixed[d.target as usize]) {
            d.severity.report_diag(
                FunctionError::NotUniform(d.what).with_span_static(d.span, "this needs uniform values and control flow"),
                |e, level| log::log!(level, "{e}"),
            )?;
        }
        Ok(())
    }

    /// Demands that `target` is uniform.
    fn demand(&mut self, severity: Severity, target: Node, span: Span, what: &'static str) {
        let i = match severity {
            Severity::Off => return,
            Severity::Error => 0,
            Severity::Warning => 1,
            Severity::Info => 2,
        };
        self.edge(DEMANDS[i], target);
        self.demands.push(Demand { target, severity, span, what });
    }

    /// How bad it is to break `rule` at a place: what the closest attribute
    /// around it says, or the function, or the module.
    fn severity(&self, rule: Rule, span: Span) -> Severity {
        let at = span.to_range().map_or(0, |r| r.start);
        let mut around: Vec<_> = self
            .module
            .diagnostic_ranges
            .iter()
            .filter_map(|&(s, leaf)| Some((s.to_range()?, leaf)))
            .filter(|(r, _)| r.contains(&at))
            .collect();
        around.sort_by_key(|(r, _)| r.len());
        around
            .iter()
            .find_map(|&(_, leaf)| DiagnosticFilterNode::find(leaf, &self.module.diagnostic_filters, rule))
            .unwrap_or_else(|| {
                DiagnosticFilterNode::search(self.fun.diagnostic_filter_leaf, &self.module.diagnostic_filters, rule)
            })
    }

    fn root(&self, mut pointer: Handle<E>) -> Root {
        loop {
            match self.fun.expressions[pointer] {
                E::Access { base, .. } | E::AccessIndex { base, .. } => pointer = base,
                E::LocalVariable(v) => return Root::Var(v.index()),
                E::FunctionArgument(i) => return Root::Var(self.fun.local_variables.len() + i as usize),
                E::GlobalVariable(g) => return Root::Global(g),
                _ => return Root::Unknown,
            }
        }
    }

    /// What a pointer leads to: the node of a variable of ours, a source of
    /// different values, or nothing when all see the same.
    fn held(&self, pointer: Handle<E>) -> Option<Node> {
        match self.root(pointer) {
            Root::Var(i) => Some(self.vars[i]),
            Root::Global(g) => match self.module.global_variables[g].space {
                crate::AddressSpace::Uniform | crate::AddressSpace::Handle | crate::AddressSpace::Immediate => None,
                crate::AddressSpace::Storage { access } if !access.contains(crate::StorageAccess::STORE) => None,
                _ => Some(MIXED),
            },
            Root::Unknown => Some(MIXED),
        }
    }

    /// Whether others can write to an image while it is read.
    fn is_shared(&self, image: Handle<E>) -> bool {
        let ty = match self.root(image) {
            Root::Global(g) => self.module.global_variables[g].ty,
            Root::Var(i) => match self.fun.arguments.get(i.wrapping_sub(self.fun.local_variables.len())) {
                Some(arg) => arg.ty,
                None => return true,
            },
            Root::Unknown => return true,
        };
        let mut inner = &self.module.types[ty].inner;
        if let crate::TypeInner::BindingArray { base, .. } = *inner {
            inner = &self.module.types[base].inner;
        }
        matches!(*inner, crate::TypeInner::Image { class: crate::ImageClass::Storage { access, .. }, .. }
            if access.contains(crate::StorageAccess::STORE))
    }

    /// The node of an expression. One that no statement evaluates is the same
    /// everywhere.
    fn value(&mut self, e: Handle<E>) -> Node {
        if let Some(n) = self.values[e.index()] {
            return n;
        }
        let n = match self.fun.expressions[e] {
            E::FunctionArgument(i) => self.params[i as usize],
            _ => self.evaluate(e, None),
        };
        self.values[e.index()] = Some(n);
        n
    }

    fn evaluate(&mut self, e: Handle<E>, flow: Option<Node>) -> Node {
        let mut to: Vec<Node> = flow.into_iter().collect();
        let mut parts: Vec<Handle<E>> = Vec::new();
        let mut slope = None;
        match self.fun.expressions[e] {
            E::FunctionArgument(i) => to.push(self.params[i as usize]),
            E::Literal(_)
            | E::Constant(_)
            | E::Override(_)
            | E::ZeroValue(_)
            | E::GlobalVariable(_)
            | E::LocalVariable(_) => {}
            E::Compose { ref components, .. } => parts.extend(components),
            E::Access { base, index } => parts.extend([base, index]),
            E::AccessIndex { base, .. } => parts.push(base),
            E::Splat { value, .. } => parts.push(value),
            E::Swizzle { vector, .. } => parts.push(vector),
            E::Load { pointer } => {
                parts.push(pointer);
                to.extend(self.held(pointer));
            }
            E::ImageSample { image, sampler, coordinate, array_index, offset, ref level, depth_ref, gather, .. } => {
                parts.extend([image, sampler, coordinate]);
                parts.extend([array_index, offset, depth_ref].into_iter().flatten());
                match *level {
                    crate::SampleLevel::Auto if gather.is_none() => slope = Some("textureSample"),
                    crate::SampleLevel::Auto | crate::SampleLevel::Zero => {}
                    crate::SampleLevel::Bias(b) => {
                        parts.push(b);
                        slope = Some("textureSampleBias");
                    }
                    crate::SampleLevel::Exact(l) => parts.push(l),
                    crate::SampleLevel::Gradient { x, y } => parts.extend([x, y]),
                }
            }
            E::ImageLoad { image, coordinate, array_index, sample, level } => {
                parts.extend([image, coordinate]);
                parts.extend([array_index, sample, level].into_iter().flatten());
                if self.is_shared(image) {
                    to.push(MIXED);
                }
            }
            E::ImageQuery { image, query } => {
                parts.push(image);
                if let crate::ImageQuery::Size { level } = query {
                    parts.extend(level);
                }
            }
            E::Unary { expr, .. } | E::As { expr, .. } | E::Bitcast { expr, .. } | E::ArrayLength(expr) => parts.push(expr),
            E::Binary { left, right, .. } => parts.extend([left, right]),
            E::Select { condition, accept, reject } => parts.extend([condition, accept, reject]),
            E::Derivative { expr, .. } => {
                parts.push(expr);
                slope = Some("a derivative");
            }
            E::Relational { argument, .. } => parts.push(argument),
            E::Math { arg, arg1, arg2, arg3, .. } => {
                parts.push(arg);
                parts.extend([arg1, arg2, arg3].into_iter().flatten());
            }
            _ => to.push(MIXED),
        }
        for p in parts {
            to.push(self.value(p));
        }
        if let Some(what) = slope {
            to.push(MIXED);
            let span = self.fun.expressions.get_span(e);
            let severity = self.severity(Rule::DerivativeUniformity, span);
            self.demand(severity, self.flow, span, what);
        }
        self.node(&to)
    }

    fn set(&mut self, e: Handle<E>, to: &[Node]) {
        self.values[e.index()] = Some(self.node(to));
    }

    /// Notes a write through a pointer.
    fn write(&mut self, pointer: Handle<E>, value: Node) {
        let Root::Var(i) = self.root(pointer) else { return };
        let place = self.value(pointer);
        let mut to = vec![self.flow, value, place];
        if !matches!(self.fun.expressions[pointer], E::LocalVariable(_) | E::FunctionArgument(_)) {
            to.push(self.vars[i]);
        }
        self.vars[i] = self.node(&to);
    }

    /// What the variables hold where several ways meet.
    fn meet(&mut self, ways: Vec<Vec<Node>>) {
        let mut ways = ways.into_iter();
        let Some(mut first) = ways.next() else { return };
        let rest: Vec<_> = ways.collect();
        for (i, n) in first.iter_mut().enumerate() {
            if rest.iter().any(|w| w[i] != *n) {
                let mut to = vec![*n];
                to.extend(rest.iter().map(|w| w[i]));
                *n = self.node(&to);
            }
        }
        self.vars = first;
    }

    fn leave(&mut self) {
        let first = self.fun.local_variables.len();
        for i in 0..self.after.len() {
            self.edge(self.after[i], self.vars[first + i]);
        }
    }

    /// Goes through a block and says what may happen after it.
    fn block(&mut self, block: &crate::Block) -> u8 {
        let mut then = NEXT;
        for (s, &span) in block.span_iter() {
            if then & NEXT == 0 {
                break;
            }
            then = (then & !NEXT) | self.statement(s, span);
        }
        then
    }

    fn statement(&mut self, s: &S, span: Span) -> u8 {
        match *s {
            S::Emit(ref range) => {
                for e in range.clone() {
                    let n = self.evaluate(e, Some(self.flow));
                    self.values[e.index()] = Some(n);
                }
            }
            S::Block(ref b) => return self.block(b),
            S::If { condition, ref accept, ref reject } => {
                let before = self.flow;
                let c = self.value(condition);
                let c = self.node(&[c, before]);
                let vars = self.vars.clone();
                let mut then = 0;
                let mut ways = Vec::new();
                let mut ends = Vec::new();
                for b in [accept, reject] {
                    self.flow = c;
                    self.vars.clone_from(&vars);
                    let t = self.block(b);
                    if t & NEXT != 0 {
                        ways.push(self.vars.clone());
                    }
                    ends.push(self.flow);
                    then |= t;
                }
                self.meet(ways);
                self.flow = if then == NEXT { before } else { self.node(&ends) };
                return then;
            }
            S::Switch { selector, ref cases } => {
                let before = self.flow;
                let c = self.value(selector);
                let c = self.node(&[c, before]);
                let vars = self.vars.clone();
                let mut then = 0;
                let mut ends = Vec::new();
                self.breaks.push(Vec::new());
                for case in cases {
                    if case.fall_through && case.body.is_empty() {
                        continue;
                    }
                    self.flow = c;
                    self.vars.clone_from(&vars);
                    let t = self.block(&case.body);
                    if t & NEXT != 0 {
                        let now = self.vars.clone();
                        self.breaks.last_mut().unwrap().push(now);
                    }
                    ends.push(self.flow);
                    then |= t;
                }
                let ways = self.breaks.pop().unwrap();
                self.meet(ways);
                if then & BREAK != 0 {
                    then = (then & !BREAK) | NEXT;
                }
                self.flow = if then == NEXT { before } else { self.node(&ends) };
                return then;
            }
            S::Loop { ref body, ref continuing, break_if } => {
                let before = self.flow;
                let head = self.node(&[before]);
                self.flow = head;
                let mut top = core::mem::take(&mut self.vars);
                for n in &mut top {
                    *n = self.node(&[*n]);
                }
                self.vars.clone_from(&top);
                self.breaks.push(Vec::new());
                self.continues.push(Vec::new());
                let mut then = self.block(body);
                let mut ways = self.continues.pop().unwrap();
                if then & NEXT != 0 {
                    ways.push(self.vars.clone());
                }
                let goes_on = !ways.is_empty();
                self.meet(ways);
                if goes_on {
                    then |= self.block(continuing);
                    if let Some(c) = break_if {
                        let c = self.value(c);
                        self.edge(head, c);
                        let now = self.vars.clone();
                        self.breaks.last_mut().unwrap().push(now);
                        then |= BREAK;
                    }
                    for (i, &n) in top.iter().enumerate() {
                        self.edge(n, self.vars[i]);
                    }
                }
                self.edge(head, self.flow);
                let ways = self.breaks.pop().unwrap();
                self.meet(ways);
                let after = (then & RETURN) | if then & BREAK != 0 { NEXT } else { 0 };
                if after == 0 {
                    self.endless.get_or_insert(span);
                }
                self.flow = if after == NEXT { before } else { head };
                return after;
            }
            S::Break => {
                let now = self.vars.clone();
                if let Some(b) = self.breaks.last_mut() {
                    b.push(now);
                }
                return BREAK;
            }
            S::Continue => {
                let now = self.vars.clone();
                if let Some(c) = self.continues.last_mut() {
                    c.push(now);
                }
                return CONTINUE;
            }
            S::Return { value } => {
                self.edge(self.returned, self.flow);
                if let Some(v) = value {
                    let v = self.value(v);
                    self.edge(self.returned, v);
                }
                self.leave();
                return RETURN;
            }
            S::Kill | S::MemoryBarrier(_) | S::ImageStore { .. } | S::ImageAtomic { .. } => {}
            S::ControlBarrier(b) => {
                let severity = if b == crate::Barrier::SUB_GROUP {
                    self.severity(Rule::SubgroupUniformity, span)
                } else {
                    Severity::Error
                };
                self.demand(severity, self.flow, span, "a barrier");
            }
            S::Store { pointer, value } => {
                let v = self.value(value);
                self.write(pointer, v);
            }
            S::Atomic { result, .. } => {
                if let Some(r) = result {
                    self.set(r, &[MIXED]);
                }
            }
            S::WorkGroupUniformLoad { pointer, result } => {
                let p = self.value(pointer);
                self.demand(Severity::Error, self.flow, span, "workgroupUniformLoad");
                self.demand(Severity::Error, p, span, "workgroupUniformLoad");
                self.set(result, &[self.flow]);
            }
            S::Call { function, ref arguments, result } => self.call(function, arguments, result, span),
            S::SubgroupBallot { result, .. } | S::SubgroupCollectiveOperation { result, .. } | S::SubgroupBallotFindBit { result, .. } => {
                self.subgroup(result, None, span);
            }
            S::SubgroupGather { mode, result, .. } => {
                let by = match mode {
                    crate::GatherMode::ShuffleDown(by) | crate::GatherMode::ShuffleUp(by) | crate::GatherMode::ShuffleXor(by) => Some(by),
                    _ => None,
                };
                self.subgroup(result, by, span);
            }
            S::RayQuery { query, ref fun } => {
                self.write(query, MIXED);
                if let crate::RayQueryFunction::Proceed { result } = *fun {
                    self.set(result, &[MIXED]);
                }
            }
            S::HitObject { hit_object, .. } => self.write(hit_object, MIXED),
            S::CooperativeStore { ref data, .. } => self.write(data.pointer, MIXED),
            S::RayPipelineFunction(_) | S::DebugPrintf { .. } => {}
        }
        NEXT
    }

    fn subgroup(&mut self, result: Handle<E>, by: Option<Handle<E>>, span: Span) {
        let severity = self.severity(Rule::SubgroupUniformity, span);
        self.demand(severity, self.flow, span, "a subgroup operation");
        if let Some(by) = by {
            let by = self.value(by);
            self.demand(severity, by, span, "a subgroup shuffle's distance");
        }
        self.set(result, &[MIXED]);
    }

    fn call(&mut self, function: Handle<crate::Function>, arguments: &[Handle<E>], result: Option<Handle<E>>, span: Span) {
        let args: Vec<Node> = arguments.iter().map(|&a| self.value(a)).collect();
        let Some(other) = self.others.get(function.index()) else {
            if let Some(r) = result {
                self.set(r, &[MIXED]);
            }
            return;
        };
        // What the pointers among them lead to; the others lead nowhere.
        let held: Vec<Option<Node>> = other.after.iter().zip(arguments).map(|(o, &a)| o.as_ref().and_then(|_| self.held(a))).collect();
        let tied = |ties: &Ties| -> Vec<Node> {
            let params = ties.params.iter().zip(&args).filter(|p| *p.0).map(|p| *p.1);
            let contents = ties.contents.iter().zip(&held).filter(|p| *p.0).filter_map(|p| *p.1);
            params.chain(contents).chain(ties.mixed.then_some(MIXED)).collect()
        };
        for (i, severity) in [Severity::Error, Severity::Warning, Severity::Info].into_iter().enumerate() {
            if other.start[i] {
                self.demand(severity, self.flow, span, "a function that is called here");
            }
            for n in tied(&Ties { mixed: false, ..other.needs[i].clone() }) {
                self.demand(severity, n, span, "an argument of this call");
            }
        }
        if let Some(r) = result {
            let mut to = tied(&other.result);
            to.push(self.flow);
            self.set(r, &to);
        }
        let after: Vec<_> = other.after.iter().map(|o| o.as_ref().map(&tied)).collect();
        for (to, &a) in after.into_iter().zip(arguments) {
            if let Some(to) = to {
                let n = self.node(&to);
                self.write(a, n);
            }
        }
    }
}
