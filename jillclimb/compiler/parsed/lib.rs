//! Keep the admitted grammar, source encoding and cache identity together.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::future::Future;
use core::pin::pin;

use jillclimb_bytecode::{CompileOptions, Goal, Program, TopLevelGoal, TopLevelOptions};
use jillclimb_parser::{EvalScope, Node, ParseError, ParseHost, Tree};
use jillclimb_policy::{Budget, Fault, Reservation, Resource, Stop};
use jillclimb_utf16::SourceText;

pub use jillclimb_lower::{LowerAccess, LowerFrame, LowerHost};

/// Until detachment, only the issuing task can borrow syntax for lowering.
/// Its live syntax charge must contribute to the peak of both passes.
pub struct Parsed<'a, 's, H: ParseHost> {
    host: &'a H,
    budget: &'a mut Budget,
    tree: Tree<H::ParseNodes>,
    source: SourceText<'s>,
    options: CompileOptions,
}

impl<H: ParseHost> Parsed<'_, '_, H> {
    /// Syntax inspection can outlive the source by relinquishing lowering.
    pub fn detach(self) -> Tree<H::ParseNodes> {
        self.tree
    }

    pub const fn storage_bytes(&self) -> usize {
        self.tree.storage_bytes()
    }

    pub const fn peak_frames(&self) -> usize {
        self.tree.peak_frames()
    }

    /// A host view can signal cancellation even when it loses its slots.
    pub fn input(&mut self) -> Result<Input<'_, H>, Fault<Infallible>> {
        self.budget.poll(self.host).map_err(Stop::fault)?;
        let nodes = self.tree.nodes();
        self.budget.poll(self.host).map_err(Stop::fault)?;
        let nodes = nodes.ok_or(Fault::Capacity)?;
        let mut options = self.options;
        if options.goal == Goal::Eval {
            options.strict = nodes.last().ok_or(Fault::InvalidState)?.strict;
        }
        Ok(Input {
            host: self.host,
            budget: self.budget,
            source: self.source,
            options,
            nodes,
        })
    }
}

/// Use the very same node view for constructor validation and both lowering passes.
pub struct Input<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    source: SourceText<'a>,
    options: CompileOptions,
    nodes: &'a [Node],
}

impl<H> Input<'_, H> {
    pub const fn nodes(&self) -> &[Node] {
        self.nodes
    }

    pub fn lower(
        self,
    ) -> impl Future<Output = Result<Program<H::BytecodeBuffer>, Fault<H::CodeError>>> + Send
    where
        H: LowerAccess,
    {
        jillclimb_lower::lower(
            self.host,
            self.budget,
            self.source,
            self.options,
            self.nodes,
        )
    }
}

pub enum Generated {
    Script,
    Eval { strict: bool, scope: EvalScope },
}

pub async fn parse<'a, 's, H>(
    host: &'a H,
    budget: &'a mut Budget,
    source: &'s str,
    options: TopLevelOptions,
) -> Result<Parsed<'a, 's, H>, ParseError<H::GrammarError>>
where
    H: ParseHost,
{
    let module = match options.goal {
        TopLevelGoal::Script => false,
        TopLevelGoal::Module => true,
    };
    let tree = pin!(jillclimb_parser::parse(
        host,
        budget,
        source,
        module,
        options.strict
    ))
    .await;
    // A scratch destructor can cancel either guest outcome.
    if !matches!(tree, Err(ParseError::Fault(_))) {
        budget.poll(host).map_err(Stop::fault)?;
    }
    Ok(Parsed {
        host,
        budget,
        tree: tree?,
        source: source.into(),
        options: options.into(),
    })
}

pub async fn generated<'a, 's, H>(
    host: &'a H,
    memory: &'a mut Reservation<'_>,
    source: SourceText<'s>,
    mode: Generated,
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::GrammarError>> + Send,
) -> Result<Parsed<'a, 's, H>, ParseError<H::GrammarError>>
where
    H: ParseHost,
{
    let (options, scope) = match mode {
        Generated::Script => (CompileOptions::default(), EvalScope::Global),
        Generated::Eval { strict, scope } => (
            CompileOptions {
                goal: Goal::Eval,
                strict,
            },
            scope,
        ),
    };
    let before = memory.used(Resource::MemoryBytes);
    let tree = pin!(jillclimb_parser::parse_eval(
        host,
        memory,
        source,
        options.strict,
        scope,
        private
    ))
    .await?;
    let bytes = memory
        .used(Resource::MemoryBytes)
        .checked_sub(before)
        .ok_or(Fault::InvalidState)?;
    memory.reclaim_storage(bytes)?;
    if tree.storage_bytes() != bytes {
        return Err(Fault::Capacity.into());
    }
    Ok(Parsed {
        host,
        budget: memory,
        tree,
        source,
        options,
    })
}
