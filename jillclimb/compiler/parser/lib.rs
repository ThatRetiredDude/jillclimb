//! Nonrecursive script and module parsing with host-owned scratch storage.

#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::pin::pin;
use core::slice::SliceIndex;

use jillclimb_parse_core::{Action, Context, Cursor, Error, Reader, Rule};
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Resource, Stop};
use jillclimb_utf16::SourceText;

pub use jillclimb_parse_context::EvalScope;
pub use jillclimb_parse_core::{GrammarSyntax, LiteralSyntax, ParseError, RegExpSyntax};
pub use jillclimb_parse_regexp::{PatternAccess, PatternGrammar, PatternHost, PatternSlot};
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

/// Optional syntax restrictions for tools checking earlier editions.
/// Unrelated productions, evaluation and bytecode always use current semantics.
#[derive(Clone, Copy, Debug)]
pub struct SyntaxFeatures {
    pub class_fields: bool,
    pub patterns: PatternGrammar,
}

impl SyntaxFeatures {
    pub const CURRENT: Self = Self {
        class_fields: true,
        patterns: PatternGrammar::CURRENT,
    };
}

pub struct Tree<B> {
    buffer: B,
    used: usize,
    bytes: usize,
    peak_frames: usize,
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

/// Only a reservation can change the number of parser slots.
struct Scratch<B> {
    slots: usize,
    buffer: B,
}

impl<B> Scratch<B> {
    /// Admit both quotas before selecting a provider. Only convert its
    /// own error, after the reservation has unwound.
    async fn new<H, T, F, P, E>(
        host: &H,
        memory: &mut Reservation<'_>,
        slots: usize,
        request: impl FnOnce(usize) -> F + Send,
    ) -> Result<Self, Fault<E>>
    where
        H: Cancellation,
        B: AsRef<[T]> + AsMut<[T]>,
        F: Future<Output = Result<B, P>> + Send,
        P: core::error::Error + Send + Into<E> + 'static,
    {
        let buffer = pin!(memory.extend_storage(host, slots, || request(slots)))
            .await
            .map_err(|fault| fault.map_host(Into::into))?;
        Ok(Self { slots, buffer })
    }

    fn view<'a, H, T, I>(
        &'a mut self,
        host: &H,
        budget: &mut Budget,
        index: I,
    ) -> Result<&'a mut I::Output, Fault<Infallible>>
    where
        H: Cancellation,
        T: 'a,
        B: AsMut<[T]>,
        I: SliceIndex<[T]>,
    {
        let view = self.buffer.as_mut();
        budget.poll(host).map_err(Stop::fault)?;
        if view.len() != self.slots {
            return Err(Fault::Capacity);
        }
        view.get_mut(index).ok_or(Fault::Capacity)
    }

    /// Append to a charged slot only after checking its current view.
    fn append<H, T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        index: usize,
        value: T,
    ) -> Result<usize, Fault<Infallible>>
    where
        H: Cancellation,
        B: AsMut<[T]>,
    {
        let slot = self.view(host, budget, index)?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        *slot = value;
        Ok(next)
    }

    /// Account for both allocations until the old buffer has been dropped.
    async fn grow<H, T, F, P, E>(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        request: impl FnOnce(usize) -> F + Send,
    ) -> Result<(), Fault<E>>
    where
        H: Cancellation,
        T: Copy,
        B: AsRef<[T]> + AsMut<[T]>,
        F: Future<Output = Result<B, P>> + Send,
        P: core::error::Error + Send + Into<E> + 'static,
    {
        let required = self.slots.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = memory.growth::<T, _>(self.slots, required, usize::MAX)?;
        memory
            .spend(host, Resource::ParseWork, self.slots)
            .map_err(Stop::fault)?;
        let mut next = pin!(Self::new(host, memory, slots, request)).await?;
        let src = self.view(host, memory, ..).map_err(Fault::widen)?;
        let size = size_of_val(src);
        next.view(host, memory, ..src.len())
            .map_err(Fault::widen)?
            .copy_from_slice(src);
        *self = next;
        memory.shrink(size)
    }
}

/// Grammar output awaiting strictness, scope and regular expression checks.
struct Forest<B> {
    nodes: Scratch<B>,
    used: usize,
    peak_frames: usize,
    patterns: bool,
}

impl<B> Forest<B>
where
    B: AsRef<[Node]> + AsMut<[Node]> + Send,
{
    async fn read<H>(
        host: &H,
        memory: &mut Reservation<'_>,
        source: &str,
        module: bool,
        strict: bool,
    ) -> Result<Self, ParseError<H::GrammarError>>
    where
        H: GrammarAccess<ParseNodes = B>,
    {
        let mut cursor = Cursor::new(source, module);
        let initial = source.len().clamp(1, 8);
        let nodes = |slots| host.node_provider().parse_nodes(slots);
        let stack = |slots| host.parse_frame_provider().parse_frames(slots);
        let mut forest = Self {
            nodes: pin!(Scratch::new(host, memory, initial, nodes)).await?,
            used: 0,
            peak_frames: 0,
            patterns: false,
        };
        let mut frames = pin!(Scratch::new(host, memory, initial, stack)).await?;
        let context = Context {
            module,
            strict: strict || module,
            ..Context::default()
        };
        let mut call = Some((Rule::Program, context));
        let mut depth = 0_usize;
        loop {
            if let Some((rule, context)) = call {
                if depth == frames.slots {
                    pin!(frames.grow(host, memory, stack)).await?;
                }
                depth = frames
                    .append(host, memory, depth, ParseFrame::new(rule, context))
                    .map_err(Fault::widen)?;
                forest.peak_frames = forest.peak_frames.max(depth);
            }
            let Some(index) = depth.checked_sub(1) else {
                break;
            };
            let (action, context, pending) = forest
                .step(host, memory, &mut frames, index, &mut cursor)
                .map_err(ParseError::widen)?;
            if let Some(node) = pending {
                forest.patterns |= node.kind == Kind::RegExp;
                if forest.used == forest.nodes.slots {
                    pin!(forest.nodes.grow(host, memory, nodes)).await?;
                }
                forest.used = forest
                    .nodes
                    .append(host, memory, forest.used, node)
                    .map_err(Fault::widen)?;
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
        let size = frames
            .slots
            .checked_mul(size_of::<ParseFrame>())
            .ok_or(Fault::Overflow)?;
        drop(frames);
        memory.shrink(size)?;

        Ok(forest)
    }

    /// End both checked mutable views before either stack can grow.
    fn step<H, F>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        frames: &mut Scratch<F>,
        index: usize,
        cursor: &mut Cursor<'_>,
    ) -> Result<(Action, Context, Option<Node>), ParseError<Infallible>>
    where
        H: Cancellation,
        F: AsMut<[ParseFrame]>,
    {
        budget.spend(host, Resource::ParseWork, 1)?;
        let frame = frames.view(host, budget, index)?;
        let parsed = self.nodes.view(host, budget, ..self.used)?;
        let (action, pending) = frame.step(cursor, parsed)?;
        Ok((action, frame.context, pending))
    }

    fn resolve<H, E>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: &str,
        eval: EvalScope,
        private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<E>>,
    ) -> Result<(), ParseError<E>>
    where
        H: Cancellation,
    {
        let output = self
            .nodes
            .view(host, budget, ..self.used)
            .map_err(Fault::widen)?;
        check_syntax(host, budget, source, output, eval).map_err(ParseError::widen)?;
        jillclimb_parse_scope::check_in(host, budget, source, output, private)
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
    parse_with_features(
        host,
        budget,
        source,
        module,
        strict,
        SyntaxFeatures::CURRENT,
    )
}

/// Restrict class and pattern grammar without changing the source or goal.
pub fn parse_with_features<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    module: bool,
    strict: bool,
    features: SyntaxFeatures,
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
        (EvalScope::Global, features),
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
    parse_in(
        host,
        budget,
        source.into(),
        false,
        strict,
        (eval, SyntaxFeatures::CURRENT),
        private,
    )
}

async fn parse_in<H>(
    host: &H,
    budget: &mut Budget,
    text: SourceText<'_>,
    module: bool,
    strict: bool,
    (eval, features): (EvalScope, SyntaxFeatures),
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::GrammarError>> + Send,
) -> Result<Tree<H::ParseNodes>, ParseError<H::GrammarError>>
where
    H: ParseHost,
{
    let source = text.spelling;
    budget.spend(host, Resource::ParseWork, source.len())?;
    u32::try_from(source.len()).map_err(|_| Fault::Overflow)?;
    let mut memory = budget.reserve_live(host, Resource::MemoryBytes, 0)?;
    let mut forest = pin!(Forest::read(host, &mut memory, source, module, strict)).await?;
    forest.resolve(host, &mut memory, source, eval, private)?;
    let tree = Tree {
        buffer: forest.nodes.buffer,
        used: forest.used,
        peak_frames: forest.peak_frames,
        bytes: memory.storage_bytes().ok_or(Fault::InvalidState)?,
    };
    let syntax = tree
        .syntax(host, &mut memory, module)
        .map_err(Fault::widen)?;
    if !features.class_fields {
        for node in syntax {
            memory.spend(host, Resource::ParseWork, 1)?;
            if matches!(
                node.kind,
                Kind::Field | Kind::PrivateIdentifier | Kind::StaticBlock
            ) {
                let offset = usize::try_from(node.span.start).map_err(|_| Fault::Overflow)?;
                return Err(ParseError::Syntax(offset));
            }
        }
    }
    if forest.patterns {
        pin!(jillclimb_parse_regexp::check_in(
            host,
            &mut memory,
            text,
            syntax,
            features.patterns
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
    jillclimb_parse_module::check(host, budget, source, nodes)?;
    jillclimb_parse_stmt::check(host, budget, source, nodes)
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
