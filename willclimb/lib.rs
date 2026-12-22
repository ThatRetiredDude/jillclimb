//! Interpret validated WebAssembly 3.0 modules by reference.
#![no_std]
#![forbid(unsafe_code)]

pub use climb_credit::{ExcessGrant, Limit, Policy, PumpError, Refillable, Request, Resource};
pub use climb_fuel_pump::{FuelLock, FuelPump, FuelTicket, GrantError};
pub use willclimb_cache::{
    CacheError, CacheImage, CacheLayout, MODULE_VERSION, export_cache, import_cache,
};
pub use willclimb_engine::{
    Admission, BridgePayer, CallEntry, Callback, CallbackError, CollectedImports, ExportError,
    GlobalEntry, Growth, ImportBuilder, ImportGrant, ImportResolution, Instance, MemoryEntry,
    MemoryId, Mirror, MirrorId, MirrorTransfer, ModuleRejection, Notification, Operand, Reply,
    Retention, SignatureEntry, Step, Store, StoreImport, Suspension, SyncDirection, TableEntry,
    TagEntry, TypeEntry, Wake,
};
pub use willclimb_module as module;
pub use willclimb_module::{Error as ParseError, Limits, Module};
pub use willclimb_snapshot::{
    Checkpoint, CheckpointParts, Record, SNAPSHOT_VERSION, SnapshotError, SnapshotReader,
    SnapshotWriter,
};
pub use willclimb_storage::{
    Allocation, Buffer, EmbeddingLimits, Storage, SuffixWriter, VacantSuffix,
};
pub use willclimb_task::{
    DirectReply, Error, Host, HostError, HostException, HostRef, HostValue, RawValues, Results,
    Values,
};
pub use willclimb_value::{
    Binding, EqRef, ExceptionId, Extern, FuncAddr, GlobalAddr, I31, MemoryAddr, Reference,
    SignatureAddr, TableAddr, TagId, Trap, TypeOwner, Value, WrappedId,
};

/// Compilation is a standalone operation with fresh limits. Only validated
/// modules may be linked. Validation never calls an imported function.
pub fn parse<H>(host: &H, bytes: &[u8], limits: Limits) -> Result<Module<H>, ParseError>
where
    H: Storage,
{
    module::parse_sized(host, bytes, limits, &CacheLayout::default())
}
