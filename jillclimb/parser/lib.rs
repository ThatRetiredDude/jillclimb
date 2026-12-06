//! Nonrecursive script and module parsing with host-owned scratch storage.

#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;

use parse_core::{Action, Context, Cursor, Error, Reader, Rule};
use policy::{Budget, Fault, Host, Reservation, Resource};

pub use parse_context::EvalScope;
pub use parse_core::ParseError;
pub use parse_regexp::{PatternHost, PatternSlot};
pub use syntax::{Id, Kind, Legacy, Node, Span};

pub trait ParseHost: PatternHost {
    type ParseNodes: AsRef<[Node]> + AsMut<[Node]>;
    type ParseFrames: AsRef<[ParseFrame]> + AsMut<[ParseFrame]>;

    fn parse_nodes(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ParseNodes, Self::Error>>;
    fn parse_frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ParseFrames, Self::Error>>;
}

pub struct Tree<B> {
    buffer: B,
    used: usize,
}

impl<B: AsRef<[Node]>> Tree<B> {
    pub fn nodes(&self) -> Option<&[Node]> {
        self.buffer.as_ref().get(..self.used)
    }

    /// Live bytes charged to the caller, including unused capacity.
    pub fn storage_bytes(&self) -> usize {
        size_of_val(self.buffer.as_ref())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ParseFrame {
    context: Context,
    state: State,
}

impl ParseFrame {
    fn new(rule: Rule, context: Context) -> Self {
        let state = match rule {
            Rule::Program | Rule::Block | Rule::Body | Rule::Statement | Rule::Item => {
                State::Statement(parse_stmt::State::new(rule))
            }
            Rule::Expression { .. } => State::Expression(parse_expr::State::new(rule)),
            Rule::MemberStart { .. } | Rule::MemberTail { .. } => {
                State::Member(parse_member::State::new(rule))
            }
            Rule::Object | Rule::Array | Rule::PropertyName | Rule::BindingPattern => {
                State::Literal(parse_literal::State::new(rule))
            }
            Rule::Function(_) | Rule::Method(_) | Rule::Parameters => {
                State::Function(parse_function::State::new(rule))
            }
            Rule::Class(_) => State::Class(parse_class::State::new(rule)),
            Rule::ModuleItem => State::Module(parse_module::State::new(rule)),
        };
        Self { context, state }
    }

    fn step(
        &mut self,
        cursor: &mut Cursor<'_>,
        nodes: &mut [Node],
    ) -> Result<(Action, Option<Node>), Error> {
        let mut reader = Reader::new(self.context, cursor, nodes);
        let action = match &mut self.state {
            State::Statement(state) => state.step(&mut reader)?,
            State::Expression(state) => state.step(&mut reader)?,
            State::Member(state) => state.step(&mut reader)?,
            State::Literal(state) => state.step(&mut reader)?,
            State::Function(state) => state.step(&mut reader)?,
            State::Class(state) => state.step(&mut reader)?,
            State::Module(state) => state.step(&mut reader)?,
        };
        self.context = reader.context;
        Ok((action, reader.finish()))
    }
}

impl Default for ParseFrame {
    fn default() -> Self {
        Self::new(Rule::Program, Context::default())
    }
}

#[derive(Clone, Copy, Debug)]
enum State {
    Statement(parse_stmt::State),
    Expression(parse_expr::State),
    Member(parse_member::State),
    Literal(parse_literal::State),
    Function(parse_function::State),
    Class(parse_class::State),
    Module(parse_module::State),
}

/// Charge source bytes and parser work even if grammar fails. Only storage
/// for the resulting tree remains charged on success.
pub fn parse<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    module: bool,
    strict: bool,
) -> impl Future<Output = Result<Tree<H::ParseNodes>, ParseError<H::Error>>>
where
    H: ParseHost,
{
    parse_in(host, budget, source, module, strict, EvalScope::Global)
}

/// Eval always parses a Script. Only direct eval inherits lexical context.
pub fn parse_eval<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    strict: bool,
    eval: EvalScope,
) -> impl Future<Output = Result<Tree<H::ParseNodes>, ParseError<H::Error>>>
where
    H: ParseHost,
{
    parse_in(host, budget, source, false, strict, eval)
}

async fn parse_in<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    module: bool,
    strict: bool,
    eval: EvalScope,
) -> Result<Tree<H::ParseNodes>, ParseError<H::Error>>
where
    H: ParseHost,
{
    budget.charge(host, Resource::SourceBytes, source.len())?;
    budget.charge(host, Resource::ParseWork, source.len())?;
    u32::try_from(source.len()).map_err(|_| Fault::Overflow)?;
    let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
    let mut cursor = Cursor::new(source, module);
    let initial = source.len().clamp(1, 8);
    let mut nodes =
        pin!(memory.extend_storage(host, initial, || host.parse_nodes(initial))).await?;
    let mut frames =
        pin!(memory.extend_storage(host, initial, || host.parse_frames(initial))).await?;
    let mut used = 0;
    let mut depth = 1_usize;
    let mut patterns = false;
    let context = Context {
        module,
        strict: strict || module,
        ..Context::default()
    };
    *frames.as_mut().first_mut().ok_or(Fault::Capacity)? = ParseFrame::new(Rule::Program, context);

    while let Some(index) = depth.checked_sub(1) {
        memory.charge(host, Resource::ParseWork, 1)?;
        let frame = frames.as_mut().get_mut(index).ok_or(Fault::Capacity)?;
        let (action, pending) = frame.step(
            &mut cursor,
            nodes.as_mut().get_mut(..used).ok_or(Fault::Capacity)?,
        )?;
        let context = frame.context;
        if let Some(node) = pending {
            patterns |= node.kind == Kind::RegExp;
            if used == nodes.as_ref().len() {
                pin!(grow(host, &mut memory, &mut nodes, |slots| {
                    host.parse_nodes(slots)
                }))
                .await?;
            }
            *nodes.as_mut().get_mut(used).ok_or(Fault::Capacity)? = node;
            used = used.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let (rule, context) = match action {
            Action::Done => {
                depth = index;
                continue;
            }
            Action::Next => continue,
            Action::Call(rule) => (rule, context),
            Action::CallIn(rule, context) => (rule, context),
        };
        if depth == frames.as_ref().len() {
            pin!(grow(host, &mut memory, &mut frames, |slots| {
                host.parse_frames(slots)
            }))
            .await?;
        }
        *frames.as_mut().get_mut(depth).ok_or(Fault::Capacity)? = ParseFrame::new(rule, context);
        depth = depth.checked_add(1).ok_or(Fault::Overflow)?;
    }
    let size = size_of_val(frames.as_ref());
    drop(frames);
    memory.shrink(size)?;
    let output = nodes.as_mut().get_mut(..used).ok_or(Fault::Capacity)?;
    strictness(host, &mut memory, output)?;
    parse_literal::resolve(host, &mut memory, source, output)?;
    parse_context::check(host, &mut memory, source, output, eval)?;
    parse_function::check(host, &mut memory, source, output)?;
    parse_module::check(host, &mut memory, source, output)?;
    parse_stmt::check(host, &mut memory, source, output)?;
    parse_scope::check(host, &mut memory, source, output)?;
    let tree = Tree {
        buffer: nodes,
        used,
    };
    let root = tree
        .nodes()
        .and_then(|nodes| nodes.last())
        .ok_or(Fault::InvalidState)?;
    let kind = if module { Kind::Module } else { Kind::Script };
    if root.kind != kind || root.subtree_start != 0 {
        return Err(Fault::InvalidState.into());
    }
    if patterns {
        let syntax = tree.nodes().ok_or(Fault::Capacity)?;
        pin!(parse_regexp::check(host, &mut memory, source, syntax)).await?;
    }
    memory.check(host)?;
    memory.keep();
    Ok(tree)
}

/// Account for both allocations until the old buffer has been dropped.
async fn grow<H, T, B, F>(
    host: &H,
    memory: &mut Reservation<'_>,
    buffer: &mut B,
    request: impl FnOnce(usize) -> F,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    T: Copy,
    B: AsRef<[T]> + AsMut<[T]>,
    F: Future<Output = Result<B, H::Error>>,
{
    let used = buffer.as_ref().len();
    let required = used.checked_add(1).ok_or(Fault::Overflow)?;
    let capacity = memory.growth::<T, _>(used, required, usize::MAX)?;
    memory.charge(host, Resource::ParseWork, used)?;
    let mut next = pin!(memory.extend_storage(host, capacity, || request(capacity))).await?;
    let src = buffer.as_ref().get(..used).ok_or(Fault::Capacity)?;
    let size = size_of_val(src);
    next.as_mut()
        .get_mut(..used)
        .ok_or(Fault::Capacity)?
        .copy_from_slice(src);
    *buffer = next;
    memory.shrink(size)
}

/// Strictness also applies to text parsed before a directive, notably the
/// function name, parameters and earlier literals in a directive prologue.
fn strictness<H>(
    host: &H,
    budget: &mut Budget,
    nodes: &mut [Node],
) -> Result<(), ParseError<H::Error>>
where
    H: Host,
{
    for index in (0..nodes.len()).rev() {
        budget.charge(host, Resource::ParseWork, 1)?;
        let node = nodes.get(index).ok_or(Error::InvalidState)?;
        let mut strict =
            node.strict || matches!(node.kind, Kind::ClassDeclaration | Kind::ClassExpression);
        if let Some(parent) = node.parent {
            if parent.index() <= index {
                return Err(Error::InvalidState.into());
            }
            strict |= nodes.get(parent.index()).ok_or(Error::InvalidState)?.strict;
        }
        if !strict && node.kind.is_function() {
            // In postorder the last child immediately precedes its parent.
            let previous = index.checked_sub(1).ok_or(Error::InvalidState)?;
            let body = nodes.get(previous).ok_or(Error::InvalidState)?;
            strict = body.kind == Kind::Block && body.strict;
        }
        if strict && node.legacy == Legacy::StrictError {
            let offset = usize::try_from(node.token.start).map_err(|_| Error::Overflow)?;
            return Err(ParseError::Syntax(offset));
        }
        nodes.get_mut(index).ok_or(Error::InvalidState)?.strict = strict;
    }
    Ok(())
}
