//! Compile once and asynchronously execute verified instructions in isolated realms.
#![no_std]

use core::error::Error;
use core::fmt;
use core::pin::pin;

use jillclimb_parser::ParseError;

pub use climb_fuel_pump::{FuelLock, FuelPump, FuelState, FuelTicket, GrantError};
pub use jillclimb_bigint_store::BigIntHost;
pub use jillclimb_bootstrap::Pristine;
pub use jillclimb_buffers::{
    BindError, BindingError, BufferHost, BufferSlot, SharedError, SharedId, SharedMemory,
    SharedToken,
};
pub use jillclimb_builtin::{
    Clock, ClockHost, Entropy, EntropyHost, JsonHost, JsonQuoting, JsonRecord, MatchAccess,
    MatchFrame, MatchHost, NoClock, NoEntropy, RegExpAccess,
};
pub use jillclimb_bytecode as bytecode;
pub use jillclimb_bytecode::{
    CodeHost, CodeVerifier, CompileOptions, Goal, ImageAccess, ImageHost, Program,
    VerificationAccess, VerificationHost, VerificationSlot,
};
pub use jillclimb_cache::{
    CacheError, CacheHeader, CacheReader, CacheRecord, CacheRecordError, export_cache, import_cache,
};
pub use jillclimb_call::ErrorKind;
pub use jillclimb_collation::Ducet;
pub use jillclimb_collection::{CollectionAccess, CollectionHost, CollectionSlot};
pub use jillclimb_compile_permission::{
    NoStringCompilation, StringCompilationHost, StringCompilationPermission,
};
pub use jillclimb_cursor::Cursor;
pub use jillclimb_dynamic::{DynamicHost, SourceAccess};
pub use jillclimb_environment::{EnvironmentAccess, EnvironmentHost, EnvironmentSlot};
pub use jillclimb_extension::{
    BigInt, ExtensionHost, ExtensionId, HostBinding, HostCall, HostResult, IsolatedShared,
    OrdinaryProperty, OwnValue, RealmSetup, SharedArgument, SharedRequest,
};
pub use jillclimb_frames::{
    CallLimit, Frame, FrameHost, RegisterAccess, RegisterBuffer, RegisterHost, StackHost,
};
pub use jillclimb_heap::{HeapHost, HeapSlot};
pub use jillclimb_import_permission::{ImportHost, ImportPermission, NoImports};
pub use jillclimb_jobs::{JobHost, JobSlot};
pub use jillclimb_json_module::{JsonModule, JsonModuleError, JsonModuleSlot, JsonModuleStorage};
pub use jillclimb_lower::{LowerAccess, LowerFrame, LowerHost};
pub use jillclimb_module_graph::{
    DynamicRequest, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot,
    ReferrerId, module_specifier,
};
pub use jillclimb_module_state::{ModuleStateHost, ModuleStateSlot};
pub use jillclimb_parser::{
    GrammarAccess, GrammarSyntax, Kind, LiteralSyntax, Node, NodeHost, ParseFrame, ParseFrameHost,
    ParseHost, PatternAccess, PatternGrammar, PatternHost, PatternSlot, RegExpSyntax,
    SyntaxFeatures, Tree,
};
pub use jillclimb_policy::{
    Budget, Cancellation, Capability, Fault, Host, Limit, Policy, PumpError, Request, Resource,
    Stop,
};
pub use jillclimb_programs::{ProgramHost, ProgramSlot};
pub use jillclimb_realm_permission::{
    NoSecondaryRealms, SecondaryRealmHost, SecondaryRealmPermission,
};
pub use jillclimb_shared_wait::{WaitQueue, WaitSignal, WaitSlot};
pub use jillclimb_snapshot::{
    Atom, Checkpoint, Reader as SnapshotReader, SNAPSHOT_VERSION, SnapshotError,
    SnapshotRecordError, Writer as SnapshotWriter,
};
pub use jillclimb_suspension::{Slot as SuspensionSlot, SuspensionAccess, SuspensionHost};
pub use jillclimb_text_module::TextModule;
pub use jillclimb_value::{BigIntId, ModuleIdentity, ObjectId, StringId, SymbolId, Value};
pub use jillclimb_vm::{
    ErrorLabel, ExecutionError, GlobalBinding, Lock, ModuleError, ObjectHandle, ObjectPreview,
    Realm, Runtime, Timeout, UnhandledRejections,
};
pub use jillclimb_vm_call::Activation;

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
            } => Some(cause.error()),
        }
    }
}

/// The original, source-independent cause of a syntax or early error.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SyntaxCause {
    Grammar(GrammarSyntax),
    Literal(LiteralSyntax),
    RegExp(RegExpSyntax),
}

impl SyntaxCause {
    fn error(&self) -> &(dyn Error + 'static) {
        match self {
            Self::Grammar(error) => error,
            Self::Literal(error) => error,
            Self::RegExp(error) => error,
        }
    }
}

impl fmt::Debug for SyntaxCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.error(), f)
    }
}

impl fmt::Display for SyntaxCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.error(), f)
    }
}

impl Error for SyntaxCause {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.error())
    }
}

/// Compile under fresh per-compilation limits. The result owns its storage
/// and does not borrow the source, host, or compilation budget.
pub async fn compile<H>(
    host: &H,
    source: &str,
    options: CompileOptions,
    policy: &Policy,
) -> Result<Program<H::BytecodeBuffer>, CompileError<H::GrammarError>>
where
    H: ParseHost + LowerAccess<CodeError = <H as GrammarAccess>::GrammarError>,
{
    let mut budget = Budget::new(policy);
    let tree = pin!(checked_parse(
        host,
        &mut budget,
        source,
        options,
        SyntaxFeatures::CURRENT
    ))
    .await?;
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
    budget.poll(host).map_err(Stop::fault)?;
    Ok(program)
}

/// Parse and check early errors for tools that inspect syntax without execution.
pub async fn parse<H>(
    host: &H,
    source: &str,
    options: CompileOptions,
    policy: &Policy,
) -> Result<Tree<H::ParseNodes>, CompileError<H::GrammarError>>
where
    H: ParseHost,
{
    let mut budget = Budget::new(policy);
    pin!(checked_parse(
        host,
        &mut budget,
        source,
        options,
        SyntaxFeatures::CURRENT
    ))
    .await
}

/// Parse a Script or Module with optional class and regular expression
/// syntax restrictions. This tool API does not produce executable bytecode.
pub async fn parse_with_features<H>(
    host: &H,
    source: &str,
    options: CompileOptions,
    features: SyntaxFeatures,
    policy: &Policy,
) -> Result<Tree<H::ParseNodes>, CompileError<H::GrammarError>>
where
    H: ParseHost,
{
    let mut budget = Budget::new(policy);
    pin!(checked_parse(host, &mut budget, source, options, features)).await
}

// A scratch buffer may signal cancellation during destruction. Check after
// the parser releases its storage and before exposing either guest outcome.
async fn checked_parse<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    options: CompileOptions,
    features: SyntaxFeatures,
) -> Result<Tree<H::ParseNodes>, CompileError<H::GrammarError>>
where
    H: ParseHost,
{
    let module = match options.goal {
        Goal::Script => false,
        Goal::Module => true,
        Goal::Eval => return Err(Fault::InvalidState.into()),
    };
    let result = pin!(jillclimb_parser::parse_with_features(
        host,
        budget,
        source,
        module,
        options.strict,
        features,
    ))
    .await;
    if !matches!(result, Err(ParseError::Fault(_))) {
        budget.poll(host).map_err(Stop::fault)?;
    }
    Ok(result?)
}
