//! Nonrecursive script and module parsing with host-owned scratch storage.

#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;
use core::slice::SliceIndex;

use jillclimb_parse_core::{Action, Context, Cursor, Error, Reader, Rule};
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};

pub use jillclimb_parse_context::EvalScope;
pub use jillclimb_parse_core::ParseError;
pub use jillclimb_parse_regexp::{PatternHost, PatternSlot};
pub use jillclimb_syntax::{Id, Kind, Legacy, Node, Span};

pub trait ParseHost: PatternHost {
    type ParseNodes: AsRef<[Node]> + AsMut<[Node]> + Send;
    type ParseFrames: AsRef<[ParseFrame]> + AsMut<[ParseFrame]> + Send;

    fn parse_nodes(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ParseNodes, Self::Error>> + Send;
    fn parse_frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ParseFrames, Self::Error>> + Send;
}

pub struct Tree<B> {
    buffer: B,
    used: usize,
    bytes: usize,
}

impl<B: AsRef<[Node]>> Tree<B> {
    /// Reject a host view whose length changed after parsing.
    pub fn nodes(&self) -> Option<&[Node]> {
        let nodes = self.buffer.as_ref();
        if size_of_val(nodes) != self.bytes {
            return None;
        }
        nodes.get(..self.used)
    }

    /// Live bytes charged to the caller, including unused capacity.
    pub const fn storage_bytes(&self) -> usize {
        self.bytes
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
                State::Statement(jillclimb_parse_stmt::State::new(rule))
            }
            Rule::Expression { .. } => State::Expression(jillclimb_parse_expr::State::new(rule)),
            Rule::MemberStart { .. } | Rule::MemberTail { .. } => {
                State::Member(jillclimb_parse_member::State::new(rule))
            }
            Rule::Object | Rule::Array | Rule::PropertyName | Rule::BindingPattern => {
                State::Literal(jillclimb_parse_literal::State::new(rule))
            }
            Rule::Function(_) | Rule::Method(_) | Rule::Parameters => {
                State::Function(jillclimb_parse_function::State::new(rule))
            }
            Rule::Class(_) => State::Class(jillclimb_parse_class::State::new(rule)),
            Rule::ModuleItem => State::Module(jillclimb_parse_module::State::new(rule)),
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
    Statement(jillclimb_parse_stmt::State),
    Expression(jillclimb_parse_expr::State),
    Member(jillclimb_parse_member::State),
    Literal(jillclimb_parse_literal::State),
    Function(jillclimb_parse_function::State),
    Class(jillclimb_parse_class::State),
    Module(jillclimb_parse_module::State),
}

/// Only a reservation can change the number of parser slots.
struct Scratch<B> {
    slots: usize,
    buffer: B,
}

impl<B> Scratch<B> {
    fn view<'a, H, T, I>(
        &'a mut self,
        host: &H,
        budget: &mut Budget,
        index: I,
    ) -> Result<&'a mut I::Output, Fault<H::Error>>
    where
        H: Host,
        T: 'a,
        B: AsMut<[T]>,
        I: SliceIndex<[T]>,
    {
        let view = self.buffer.as_mut();
        budget.check(host)?;
        if view.len() != self.slots {
            return Err(Fault::Capacity);
        }
        view.get_mut(index).ok_or(Fault::Capacity)
    }

    /// Account for both allocations until the old buffer has been dropped.
    async fn grow<H, T, F>(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        request: impl FnOnce(usize) -> F + Send,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
        T: Copy,
        B: AsRef<[T]> + AsMut<[T]>,
        F: Future<Output = Result<B, H::Error>> + Send,
    {
        let required = self.slots.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = memory.growth::<T, _>(self.slots, required, usize::MAX)?;
        memory.charge(host, Resource::ParseWork, self.slots)?;
        let mut next = Self {
            slots,
            buffer: pin!(memory.extend_storage(host, slots, || request(slots))).await?,
        };
        let src = self.view(host, memory, ..)?;
        let size = size_of_val(src);
        next.view(host, memory, ..src.len())?.copy_from_slice(src);
        *self = next;
        memory.shrink(size)
    }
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
    parse_in(
        host,
        budget,
        source,
        module,
        strict,
        EvalScope::Global,
        |_, _| Ok(false),
    )
}

/// Eval always parses a Script. Only direct eval inherits lexical context.
pub fn parse_eval<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    strict: bool,
    eval: EvalScope,
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::Error>>,
) -> impl Future<Output = Result<Tree<H::ParseNodes>, ParseError<H::Error>>>
where
    H: ParseHost,
{
    parse_in(host, budget, source, false, strict, eval, private)
}

async fn parse_in<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    module: bool,
    strict: bool,
    eval: EvalScope,
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::Error>>,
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
    let mut nodes = Scratch {
        slots: initial,
        buffer: pin!(memory.extend_storage(host, initial, || host.parse_nodes(initial))).await?,
    };
    let mut frames = Scratch {
        slots: initial,
        buffer: pin!(memory.extend_storage(host, initial, || host.parse_frames(initial))).await?,
    };
    let mut used = 0;
    let mut depth = 1_usize;
    let mut patterns = false;
    let context = Context {
        module,
        strict: strict || module,
        ..Context::default()
    };
    let first = frames.view(host, &mut memory, 0)?;
    *first = ParseFrame::new(Rule::Program, context);

    while let Some(index) = depth.checked_sub(1) {
        memory.charge(host, Resource::ParseWork, 1)?;
        let frame = frames.view(host, &mut memory, index)?;
        let parsed = nodes.view(host, &mut memory, ..used)?;
        let (action, pending) = frame.step(&mut cursor, parsed)?;
        let context = frame.context;
        if let Some(node) = pending {
            patterns |= node.kind == Kind::RegExp;
            if used == nodes.slots {
                pin!(nodes.grow(host, &mut memory, |slots| host.parse_nodes(slots))).await?;
            }
            *nodes.view(host, &mut memory, used)? = node;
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
        if depth == frames.slots {
            pin!(frames.grow(host, &mut memory, |slots| host.parse_frames(slots))).await?;
        }
        *frames.view(host, &mut memory, depth)? = ParseFrame::new(rule, context);
        depth = depth.checked_add(1).ok_or(Fault::Overflow)?;
    }
    let size = frames
        .slots
        .checked_mul(size_of::<ParseFrame>())
        .ok_or(Fault::Overflow)?;
    drop(frames);
    memory.shrink(size)?;
    let output = nodes.view(host, &mut memory, ..used)?;
    strictness(host, &mut memory, output)?;
    jillclimb_parse_literal::resolve(host, &mut memory, source, output)?;
    jillclimb_parse_context::check(host, &mut memory, source, output, eval)?;
    jillclimb_parse_function::check(host, &mut memory, source, output)?;
    jillclimb_parse_module::check(host, &mut memory, source, output)?;
    jillclimb_parse_stmt::check(host, &mut memory, source, output)?;
    jillclimb_parse_scope::check_in(host, &mut memory, source, output, private)?;
    let tree = Tree {
        buffer: nodes.buffer,
        used,
        bytes: memory.storage_bytes().ok_or(Fault::InvalidState)?,
    };
    let syntax = tree.nodes();
    memory.check(host)?;
    let syntax = syntax.ok_or(Fault::Capacity)?;
    let root = syntax.last().ok_or(Fault::InvalidState)?;
    let kind = if module { Kind::Module } else { Kind::Script };
    if root.kind != kind || root.subtree_start != 0 {
        return Err(Fault::InvalidState.into());
    }
    if patterns {
        pin!(jillclimb_parse_regexp::check(
            host,
            &mut memory,
            source,
            syntax
        ))
        .await?;
    }
    memory.check(host)?;
    memory.keep();
    Ok(tree)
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
