//! Compile once and asynchronously execute verified instructions in isolated realms.
#![no_std]

use core::error::Error;
use core::fmt;
use core::pin::pin;

use jillclimb_parser::ParseError;

pub use jillclimb_bigint_store::BigIntHost;
pub use jillclimb_bootstrap::Pristine;
pub use jillclimb_buffers::{
    BindError, BindingError, BufferHost, BufferSlot, SharedError, SharedId, SharedMemory,
};
pub use jillclimb_builtin::{JsonHost, JsonRecord, MatchFrame, MatchHost};
pub use jillclimb_bytecode as bytecode;
pub use jillclimb_bytecode::{CodeHost, CompileOptions, Goal, Program, VerificationSlot};
pub use jillclimb_cache::{
    CacheError, CacheHeader, CacheReader, CacheRecord, CacheRecordError, export_cache, import_cache,
};
pub use jillclimb_call::ErrorKind;
pub use jillclimb_collation::Ducet;
pub use jillclimb_collection::{CollectionHost, CollectionSlot};
pub use jillclimb_cursor::Cursor;
pub use jillclimb_dynamic::DynamicHost;
pub use jillclimb_environment::{EnvironmentHost, EnvironmentSlot};
pub use jillclimb_extension::{
    BigInt, ExtensionHost, ExtensionId, HostBinding, HostCall, HostResult, IsolatedShared,
    OrdinaryProperty, OwnValue, RealmSetup, SharedArgument, SharedRequest,
};
pub use jillclimb_frames::{Frame, FrameHost};
pub use jillclimb_heap::{HeapHost, HeapSlot};
pub use jillclimb_jobs::{JobHost, JobSlot};
pub use jillclimb_lower::{LowerFrame, LowerHost};
pub use jillclimb_module_graph::{
    DynamicRequest, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot,
    ReferrerId, module_specifier,
};
pub use jillclimb_parser::{
    Kind, Node, ParseFrame, ParseHost, PatternHost, PatternSlot, RegExpSyntax, Tree,
};
pub use jillclimb_policy::{Budget, Capability, Fault, Host, Limit, Policy, Resource, Stop};
pub use jillclimb_programs::{ProgramHost, ProgramSlot};
pub use jillclimb_shared_wait::{WaitQueue, WaitSignal, WaitSlot};
pub use jillclimb_snapshot::{
    Atom, Checkpoint, LayoutError as SnapshotLayoutError, MigrationError as SnapshotMigrationError,
    MigrationIssue as SnapshotMigrationIssue, Reader as SnapshotReader, RealmSchema,
    Section as SnapshotSection, SnapshotAnchor, SnapshotError, SnapshotOrigin, SnapshotRecordError,
    SnapshotRevision, SnapshotVersion, Store, Writer as SnapshotWriter, WriterLayout,
};
pub use jillclimb_suspension::{Slot as SuspensionSlot, SuspensionHost};
pub use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};
pub use jillclimb_vm::{
    ExecutionError, Lock, ModuleError, Realm, Runtime, Timeout, UnhandledRejections,
};
pub use jillclimb_vm_call::Activation;

#[derive(Debug)]
pub enum CompileError<E> {
    /// UTF-8 byte offset of a syntax or early error. For a rejected
    /// regular expression token, this identifies its opening slash.
    Syntax {
        offset: usize,
        /// Present only if the pattern grammar checked and rejected a token.
        cause: Option<RegExpSyntax>,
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
            ParseError::RegExp { offset, cause } => Self::Syntax {
                offset,
                cause: Some(cause),
            },
            ParseError::Fault(error) => Self::Fault(error),
        }
    }
}

impl<E: fmt::Display> fmt::Display for CompileError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { offset, .. } => write!(f, "JavaScript syntax error at byte {offset}"),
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
            } => Some(cause),
        }
    }
}

/// Compile under fresh per-compilation limits. The result owns its storage
/// and does not borrow the source, host, or compilation budget.
pub async fn compile<H>(
    host: &H,
    source: &str,
    options: CompileOptions,
    policy: &Policy,
) -> Result<Program<H::BytecodeBuffer>, CompileError<H::Error>>
where
    H: ParseHost + LowerHost,
{
    let mut budget = Budget::new(policy);
    let tree = pin!(checked_parse(host, &mut budget, source, options)).await?;
    let nodes = tree.nodes().ok_or(Fault::Capacity)?;
    let program = pin!(jillclimb_lower::lower(
        host,
        &mut budget,
        source,
        options,
        nodes
    ))
    .await?;
    drop(tree);
    budget.check(host)?;
    Ok(program)
}

/// Parse and check early errors for tools that inspect syntax without execution.
pub async fn parse<H>(
    host: &H,
    source: &str,
    options: CompileOptions,
    policy: &Policy,
) -> Result<Tree<H::ParseNodes>, CompileError<H::Error>>
where
    H: ParseHost,
{
    let mut budget = Budget::new(policy);
    pin!(checked_parse(host, &mut budget, source, options)).await
}

// A scratch buffer may signal cancellation during destruction. Check after
// the parser releases its storage and before exposing either guest outcome.
async fn checked_parse<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    options: CompileOptions,
) -> Result<Tree<H::ParseNodes>, CompileError<H::Error>>
where
    H: ParseHost,
{
    let module = match options.goal {
        Goal::Script => false,
        Goal::Module => true,
        Goal::Eval => return Err(Fault::InvalidState.into()),
    };
    let result = pin!(jillclimb_parser::parse(
        host,
        budget,
        source,
        module,
        options.strict,
    ))
    .await;
    if !matches!(result, Err(ParseError::Fault(_))) {
        budget.check(host)?;
    }
    Ok(result?)
}
