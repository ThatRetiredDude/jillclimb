//! Keep the admitted grammar, source encoding and cache identity together.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::future::Future;
use core::pin::pin;

use jillclimb_bytecode::{CompileOptions, Goal, Program, TopLevel, TopLevelGoal, TopLevelOptions};
use jillclimb_parser::{EvalScope, GrammarAccess, Node, ParseError, ParseHost, SyntaxCause, Tree};
use jillclimb_policy::{Budget, Fault, Policy, Reservation, Resource, Stop};
use jillclimb_utf16::SourceText;

pub use jillclimb_lower::{LowerAccess, LowerFrame, LowerHost, SourceSite};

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

    fn lower_with_sites(
        self,
        sites: Option<&mut [SourceSite]>,
    ) -> impl Future<Output = Result<ProgramAndSiteCount<H::BytecodeBuffer>, Fault<H::CodeError>>> + Send
    where
        H: LowerAccess,
    {
        jillclimb_lower::lower_with_sites(
            self.host,
            self.budget,
            self.source,
            self.options,
            self.nodes,
            sites,
        )
    }
}

type ProgramAndSiteCount<B> = (Program<B>, usize);

pub enum Generated {
    Script,
    Eval { strict: bool, scope: EvalScope },
}

#[derive(Debug)]
pub enum CompileError<E> {
    /// UTF-8 byte offset of a syntax or early error. For a rejected
    /// literal token, this identifies its opening delimiter.
    Syntax {
        offset: usize,
        /// The cause reported by the rejecting scanner or grammar.
        cause: Option<SyntaxCause>,
    },
    Fault(Fault<E>),
}

impl<E> From<Fault<E>> for CompileError<E> {
    fn from(error: Fault<E>) -> Self {
        Self::Fault(error)
    }
}

impl<E> From<ParseError<E>> for CompileError<E> {
    fn from(error: ParseError<E>) -> Self {
        match error {
            ParseError::Syntax(offset) => Self::Syntax {
                offset,
                cause: None,
            },
            ParseError::Grammar { offset, cause } => Self::Syntax {
                offset,
                cause: Some(SyntaxCause::Grammar(cause)),
            },
            ParseError::Literal { offset, cause } => Self::Syntax {
                offset,
                cause: Some(SyntaxCause::Literal(cause)),
            },
            ParseError::RegExp { offset, cause } => Self::Syntax {
                offset,
                cause: Some(SyntaxCause::RegExp(cause)),
            },
            ParseError::Fault(error) => Self::Fault(error),
        }
    }
}

impl<E: fmt::Display> fmt::Display for CompileError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { offset, cause } => {
                write!(f, "JavaScript syntax error at byte {offset}")?;
                if let Some(reason) = cause {
                    write!(f, ": {reason}")?;
                }
                Ok(())
            }
            Self::Fault(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for CompileError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Syntax { cause: None, .. } => None,
            Self::Syntax {
                cause: Some(cause), ..
            } => Some(cause.error()),
        }
    }
}

/// Compile a top-level program, optionally recording sites in instruction order.
pub async fn compile<H>(
    host: &H,
    source: &str,
    options: TopLevelOptions,
    policy: &Policy,
    sites: Option<&mut [SourceSite]>,
) -> Result<(TopLevel<H::BytecodeBuffer>, usize), CompileError<H::GrammarError>>
where
    H: ParseHost + LowerAccess<CodeError = <H as GrammarAccess>::GrammarError>,
{
    let mut budget = Budget::new(policy);
    let mut tree = pin!(parse(host, &mut budget, source, options)).await?;
    let input = tree.input().map_err(Fault::widen)?;
    let (program, needed) = pin!(input.lower_with_sites(sites)).await?;
    drop(tree);
    budget.poll(host).map_err(Stop::fault)?;
    let program = program.into_top_level().ok_or(Fault::InvalidState)?;
    Ok((program, needed))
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
