//! Nonrecursive script and module parsing with host-owned scratch storage.

#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::marker::PhantomData;
use core::pin::pin;

use jillclimb_parse_core::{Action, Context, Cursor, Error, Reader, Rule};
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Resource, Stop, live};
use jillclimb_utf16::SourceText;

pub use jillclimb_parse_context::EvalScope;
pub use jillclimb_parse_core::{
    GrammarSyntax, LiteralSyntax, ParseError, RegExpSyntax, SyntaxCause,
};
pub use jillclimb_parse_regexp::{PatternAccess, PatternHost, PatternSlot};
pub use jillclimb_syntax::{Id, Kind, Legacy, Node, NodeHost, Span};

/// Scratch for the iterative grammar. Both views must expose the same
/// initialized slots. Drop must release a request or its owned storage.
pub trait ParseFrameHost: Sync {
    type Error: core::error::Error + Send + 'static;
    type ParseFrames: AsRef<[ParseFrame]> + AsMut<[ParseFrame]> + Send;

    fn parse_frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ParseFrames, Self::Error>> + Send;
}

/// The grammar uses two independently supplied storage services.
pub trait GrammarAccess: Cancellation {
    type GrammarError: core::error::Error + Send + 'static;
    type ParseNodes: AsRef<[Node]> + AsMut<[Node]> + Send;
    type Nodes: NodeHost<ParseNodes = Self::ParseNodes, Error: Into<Self::GrammarError>>;
    type ParseStack: ParseFrameHost<Error: Into<Self::GrammarError>>;

    fn node_provider(&self) -> &Self::Nodes;
    fn parse_frame_provider(&self) -> &Self::ParseStack;
}

impl<P> GrammarAccess for P
where
    P: Cancellation + NodeHost + ParseFrameHost<Error = <P as NodeHost>::Error>,
{
    type GrammarError = <P as NodeHost>::Error;
    type ParseNodes = P::ParseNodes;
    type Nodes = P;
    type ParseStack = P;

    fn node_provider(&self) -> &P {
        self
    }

    fn parse_frame_provider(&self) -> &P {
        self
    }
}

/// Parsing additionally checks regular expression literals.
pub trait ParseHost: GrammarAccess + PatternAccess<PatternError = Self::GrammarError> {}

impl<H> ParseHost for H where
    H: GrammarAccess + PatternAccess<PatternError = <H as GrammarAccess>::GrammarError>
{
}

pub struct Tree<B> {
    nodes: Scratch<B, Node>,
    used: usize,
    bytes: usize,
    peak_frames: usize,
}

impl<B: AsRef<[Node]>> Tree<B> {
    /// Keep the checked grammar storage through publication and lowering.
    pub fn nodes(&self) -> Option<&[Node]> {
        let nodes = self.nodes.read()?;
        if size_of_val(nodes) != self.bytes {
            return None;
        }
        nodes.get(..self.used)
    }

    /// Live bytes charged to the caller, including unused capacity.
    pub const fn storage_bytes(&self) -> usize {
        self.bytes
    }

    /// Greatest number of live grammar frames, independent of the
    /// allocation growth factor and of the native caller stack.
    pub const fn peak_frames(&self) -> usize {
        self.peak_frames
    }

    /// Check the immutable view that the regular expression pass will read.
    fn syntax<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        module: bool,
    ) -> Result<&[Node], Fault<Infallible>>
    where
        H: Cancellation,
    {
        let syntax = self.nodes();
        budget.poll(host).map_err(Stop::fault)?;
        let syntax = syntax.ok_or(Fault::Capacity)?;
        let root = syntax.last().ok_or(Fault::InvalidState)?;
        let kind = if module { Kind::Module } else { Kind::Script };
        if root.kind != kind || root.subtree_start != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(syntax)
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

/// A reservation binds slots to their element type and location. A host
/// can use one provider type for both frames and nodes.
struct Scratch<B, T> {
    kind: PhantomData<T>,
    slots: usize,
    buffer: B,
    location: Location,
}

impl<B, T> Scratch<B, T> {
    /// Each allocation grants one exclusive loan. A second host writer
    /// could replace live grammar state even at the same address.
    async fn allocate<'a, H, F, P, E>(
        owner: &'a mut Option<Self>,
        host: &H,
        memory: &mut Reservation<'_>,
        initial: usize,
        request: impl FnOnce(usize) -> F + Send,
    ) -> Result<&'a mut [T], Fault<E>>
    where
        H: Cancellation,
        T: Copy,
        B: AsRef<[T]> + AsMut<[T]>,
        F: Future<Output = Result<B, P>> + Send,
        P: core::error::Error + Send + Into<E> + 'static,
    {
        let slots = if let Some(old) = owner {
            let required = old.slots.checked_add(1).ok_or(Fault::Overflow)?;
            let slots = memory.growth::<T, _>(old.slots, required, usize::MAX)?;
            memory
                .spend(host, Resource::ParseWork, old.slots)
                .map_err(Stop::fault)?;
            slots
        } else {
            initial
        };
        let buffer = pin!(memory.extend_storage(host, slots, || request(slots)))
            .await
            .map_err(|fault| fault.map_host(Into::into))?;
        let view = buffer.as_ref();
        memory.poll(host).map_err(Stop::fault)?;
        if view.len() != slots {
            return Err(Fault::Capacity);
        }
        let location = Location::of::<B>(core::ptr::from_ref(&buffer).addr(), view.as_ptr().addr());
        let old = owner.take();
        let next = owner.insert(Self {
            slots,
            buffer,
            location,
            kind: PhantomData,
        });
        let address = core::ptr::from_ref(&next.buffer).addr();
        let view = next.buffer.as_mut();
        memory.poll(host).map_err(Stop::fault)?;
        if view.len() != slots || Location::of::<B>(address, view.as_ptr().addr()) != next.location
        {
            return Err(Fault::Capacity);
        }
        if let Some(old) = old {
            let src = old.read();
            memory.poll(host).map_err(Stop::fault)?;
            let src = src.ok_or(Fault::Capacity)?;
            let bytes = size_of_val(src);
            view.get_mut(..src.len())
                .ok_or(Fault::Capacity)?
                .copy_from_slice(src);
            drop(old);
            memory.shrink(bytes)?;
        }
        Ok(view)
    }

    fn read(&self) -> Option<&[T]>
    where
        B: AsRef<[T]>,
    {
        let owner = core::ptr::from_ref(&self.buffer).addr();
        let view = self.buffer.as_ref();
        if view.len() != self.slots
            || Location::of::<B>(owner, view.as_ptr().addr()) != self.location
        {
            return None;
        }
        Some(view)
    }
}

/// Inline slots move with the host buffer. Separately allocated slots
/// must keep their address. Neither address is ever dereferenced.
#[derive(PartialEq)]
enum Location {
    Inline(usize),
    External(usize),
}

impl Location {
    const fn of<B>(owner: usize, start: usize) -> Self {
        if let Some(offset) = start.checked_sub(owner)
            && offset < size_of::<B>()
        {
            return Self::Inline(offset);
        }
        Self::External(start)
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
) -> impl Future<Output = Result<Tree<H::ParseNodes>, ParseError<H::GrammarError>>> + Send
where
    H: ParseHost,
{
    parse_in(
        host,
        budget,
        source.into(),
        module,
        strict,
        EvalScope::Global,
        |_, _| Ok(false),
    )
}

/// Eval always parses a Script. Only direct eval inherits lexical context.
pub fn parse_eval<'s, H>(
    host: &H,
    budget: &mut Budget,
    source: impl Into<SourceText<'s>>,
    strict: bool,
    eval: EvalScope,
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::GrammarError>> + Send,
) -> impl Future<Output = Result<Tree<H::ParseNodes>, ParseError<H::GrammarError>>> + Send
where
    H: ParseHost,
{
    parse_in(host, budget, source.into(), false, strict, eval, private)
}

async fn parse_in<H>(
    host: &H,
    budget: &mut Budget,
    text: SourceText<'_>,
    module: bool,
    strict: bool,
    eval: EvalScope,
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::GrammarError>> + Send,
) -> Result<Tree<H::ParseNodes>, ParseError<H::GrammarError>>
where
    H: ParseHost,
{
    let source = text.spelling;
    budget.spend(host, Resource::ParseWork, source.len())?;
    u32::try_from(source.len()).map_err(|_| Fault::Overflow)?;
    let mut memory = budget.reserve_live(host, live::MemoryBytes, 0)?;
    let mut cursor = Cursor::new(source, module);
    let initial = source.len().clamp(1, 8);
    let nodes = |slots| host.node_provider().parse_nodes(slots);
    let stack = |slots| host.parse_frame_provider().parse_frames(slots);
    let mut output = None;
    let mut control = None;
    let mut used = 0_usize;
    let mut peak_frames = 0;
    let mut patterns = false;
    let mut parsed = pin!(Scratch::allocate(
        &mut output,
        host,
        &mut memory,
        initial,
        nodes
    ))
    .await?;
    let mut frames = pin!(Scratch::allocate(
        &mut control,
        host,
        &mut memory,
        initial,
        stack
    ))
    .await?;
    let context = Context {
        module,
        strict: strict || module,
        ..Context::default()
    };
    let mut call = Some((Rule::Program, context));
    let mut depth = 0_usize;
    loop {
        if let Some((rule, context)) = call {
            if depth == frames.len() {
                frames = pin!(Scratch::allocate(
                    &mut control,
                    host,
                    &mut memory,
                    initial,
                    stack
                ))
                .await?;
            }
            *frames.get_mut(depth).ok_or(Fault::Capacity)? = ParseFrame::new(rule, context);
            depth = depth.checked_add(1).ok_or(Fault::Overflow)?;
            peak_frames = peak_frames.max(depth);
        }
        let Some(index) = depth.checked_sub(1) else {
            break;
        };
        memory.guest_step(host).await?;
        memory.spend(host, Resource::ParseWork, 1)?;
        let frame = frames.get_mut(index).ok_or(Fault::Capacity)?;
        let (action, pending) =
            frame.step(&mut cursor, parsed.get_mut(..used).ok_or(Fault::Capacity)?)?;
        let context = frame.context;
        if let Some(node) = pending {
            patterns |= node.kind == Kind::RegExp;
            if used == parsed.len() {
                parsed = pin!(Scratch::allocate(
                    &mut output,
                    host,
                    &mut memory,
                    initial,
                    nodes
                ))
                .await?;
            }
            *parsed.get_mut(used).ok_or(Fault::Capacity)? = node;
            used = used.checked_add(1).ok_or(Fault::Overflow)?;
        }
        call = match action {
            Action::Done => {
                depth = index;
                None
            }
            Action::Next => None,
            Action::Call(rule) => Some((rule, context)),
            Action::CallIn(rule, context) => Some((rule, context)),
        };
    }
    let size = size_of_val(frames);
    let last = control.ok_or(Fault::InvalidState)?;
    let valid = last.read().is_some();
    memory.poll(host)?;
    if !valid {
        return Err(Fault::Capacity.into());
    }
    drop(last);
    memory.shrink(size)?;
    let nodes = parsed.get_mut(..used).ok_or(Fault::Capacity)?;
    check_syntax(host, &mut memory, source, nodes, eval).map_err(ParseError::widen)?;
    pin!(jillclimb_parse_stmt::check(
        host,
        &mut memory,
        source,
        nodes
    ))
    .await
    .map_err(ParseError::widen)?;
    jillclimb_parse_scope::check_in(host, &mut memory, source, nodes, private)?;
    let tree = Tree {
        nodes: output.ok_or(Fault::InvalidState)?,
        used,
        peak_frames,
        bytes: memory.storage_bytes(),
    };
    let syntax = tree
        .syntax(host, &mut memory, module)
        .map_err(Fault::widen)?;
    if patterns {
        pin!(jillclimb_parse_regexp::check(
            host,
            &mut memory,
            text,
            syntax
        ))
        .await?;
    }
    memory.poll(host)?;
    memory.keep();
    Ok(tree)
}

/// The private-name resolver runs later and can return its own host error.
fn check_syntax<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
    eval: EvalScope,
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    strictness(host, budget, nodes)?;
    jillclimb_parse_literal::resolve(host, budget, source, nodes)?;
    jillclimb_parse_context::check(host, budget, source, nodes, eval)?;
    jillclimb_parse_function::check(host, budget, source, nodes)?;
    jillclimb_parse_module::check(host, budget, source, nodes)
}

/// Strictness also applies to text parsed before a directive, notably the
/// function name, parameters and earlier literals in a directive prologue.
fn strictness<H>(
    host: &H,
    budget: &mut Budget,
    nodes: &mut [Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    for index in (0..nodes.len()).rev() {
        budget.spend(host, Resource::ParseWork, 1)?;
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
