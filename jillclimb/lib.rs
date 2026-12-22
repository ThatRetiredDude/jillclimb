//! Compile once and asynchronously execute verified instructions in isolated realms.
#![no_std]

use core::pin::pin;

pub use climb_fuel_pump::{FuelLock, FuelPump, FuelTicket, GrantError};
pub use jillclimb_bigint_store::BigIntHost;
pub use jillclimb_bootstrap::Pristine;
pub use jillclimb_buffers::{
    BindError, BindingError, BoundMirror, BufferHost, BufferSlot, LocalWrite, MemoryId, Mirror,
    MirrorId, MirrorTransfer, ObsoleteMirror, SharedBlocks, SharedError, SharedEscrow, SharedId,
    SharedMemory, SharedPrefix, SharedToken,
};
pub use jillclimb_builtin::{
    Clock, ClockHost, Entropy, EntropyHost, JsonHost, JsonRecord, MatchAccess, MatchFrame,
    MatchHost, NoClock, NoEntropy, RegExpAccess,
};
pub use jillclimb_bytecode as bytecode;
pub use jillclimb_bytecode::{
    CodeHost, CodeVerifier, ImageAccess, ImageHost, TopLevel as Program, TopLevelGoal as Goal,
    TopLevelOptions as CompileOptions, VerificationAccess, VerificationHost, VerificationSlot,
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
    BigInt, BufferDetachment, ExtensionHost, ExtensionId, ExtensionOwner, ExtensionOwners,
    Forwarded, HostArguments, HostAttributes, HostBinding, HostBuiltin, HostCall, HostDispatch,
    HostFunctionKey, HostInput, HostKey, HostPropertyName, HostResult, HostResume, Immediate,
    IntrinsicRequest, IsolatedShared, LocalAlias, MirrorRetirement, NativeCall, NativeInstallation,
    NativeResult, OrdinaryProperty, OutputArray, OutputError, OwnValue, PendingMirror,
    PendingPromise, PromiseKeys, PropertyKeyHandle, RealmIntrinsic, RealmSetup, RetainedInput,
    ScriptEvaluation, SharedArgument, SharedRequest,
};
pub use jillclimb_extension::{DispatchMirror, MirrorKey, ServiceMirror};
pub use jillclimb_frames::{
    Frame, FrameHost, RegisterAccess, RegisterBuffer, RegisterHost, StackHost,
};
pub use jillclimb_gc::GcSlot;
pub use jillclimb_heap::{HeapHost, HeapSlot, KeyFrames, RequestOwner};
pub use jillclimb_host_roots::{HandleId, OwnedValue, RootHost, RootSlot, ServiceRoot};
pub use jillclimb_import_permission::{ImportAttributes, ImportHost, ImportPermission, NoImports};
pub use jillclimb_jobs::{JobHost, JobSlot, RequestArenas};
pub use jillclimb_json_module::{JsonModule, JsonModuleError, JsonModuleSlot, JsonModuleStorage};
pub use jillclimb_module_graph::{
    DynamicRequest, LinkContext, LinkFailure, LinkReason, ModuleKey, ModuleLoader, ModuleRequest,
    ModuleResolution, ModuleSlot, ReferrerId, module_specifier,
};
pub use jillclimb_module_state::{ModuleStateHost, ModuleStateSlot};
pub use jillclimb_parsed::{CompileError, LowerAccess, LowerFrame, LowerHost};
pub use jillclimb_parser::{
    GrammarAccess, GrammarSyntax, Kind, LiteralSyntax, Node, NodeHost, ParseFrame, ParseFrameHost,
    ParseHost, PatternAccess, PatternHost, PatternSlot, RegExpSyntax, SyntaxCause, Tree,
};
pub use jillclimb_policy::{
    Budget, Cancellation, Capability, ExcessGrant, Fault, Host, Limit, OwnedBudget, Policy,
    PumpError, Refillable, Request, Resource, Stop, live,
};
pub use jillclimb_programs::{AdapterSource, ProgramHost, ProgramSlot};
pub use jillclimb_realm_permission::{
    NoSecondaryRealms, SecondaryRealmHost, SecondaryRealmPermission,
};
pub use jillclimb_shared_wait::{WaitQueue, WaitSignal, WaitSlot};
pub use jillclimb_snapshot::{
    Atom, CapturedCheckpoint, Checkpoint, FieldKind as SnapshotFieldKind, OLDEST_SNAPSHOT_VERSION,
    Reader as SnapshotReader, RootKey, SNAPSHOT_VERSION, SavedObject, SnapshotError,
    SnapshotRecordError, StoredCheckpoint, Structure as SnapshotStructure,
    StructureCallback as SnapshotStructureCallback, Writer as SnapshotWriter,
};
pub use jillclimb_suspension::{Slot as SuspensionSlot, SuspensionAccess, SuspensionHost};
pub use jillclimb_text_module::TextModule;
pub use jillclimb_trace_display::{MappedProgram, SourceSite, TraceDisplay, compile_with_sites};
pub use jillclimb_value::{BigIntId, ModuleIdentity, ObjectId, StringId, SymbolId, Value};
pub use jillclimb_vm::{
    BigIntHandle, ErrorLabel, ExceptionTrace, ExecutionError, GlobalBinding, GuestFrame, Lock,
    ModuleError, ObjectHandle, ObjectPreview, OwnedObject, PeerCapture, Realm, Runtime,
    StringHandle, SymbolHandle, Timeout, UnhandledRejections, ValueHandle,
};
pub use jillclimb_vm_call::Activation;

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
    let (program, _) = pin!(jillclimb_parsed::compile(
        host, source, options, policy, None
    ))
    .await?;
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
    Ok(
        pin!(jillclimb_parsed::parse(host, &mut budget, source, options))
            .await?
            .detach(),
    )
}
