//! Interpret validated WebAssembly 3.0 modules by reference.
#![no_std]
#![forbid(unsafe_code)]

pub use climb_credit::{Limit, Policy, PumpError, Request, Resource};
pub use climb_fuel_pump::{FuelLock, FuelPump, FuelState, FuelTicket, GrantError};
pub use willclimb_cache::{
    CacheError, CacheImage, CacheLayout, MODULE_VERSION, export_cache, import_cache,
};
pub use willclimb_engine::{
    CollectedImports, ImportBuilder, Instance, MemoryId, MirrorId, MirrorTransfer, Operand, Step,
    Store, SyncDirection,
};
pub use willclimb_module as module;
pub use willclimb_module::{Error as ParseError, Limits, Module};
pub use willclimb_snapshot::{
    Checkpoint, Record, SNAPSHOT_VERSION, SnapshotError, SnapshotReader, SnapshotWriter,
};
pub use willclimb_storage::{Allocation, Buffer, EmbeddingLimits, Storage};
pub use willclimb_task::{Error, Host, HostError};
pub use willclimb_value::{Extern, Reference, Trap, Value};

/// Compilation is a standalone operation with fresh limits. Only validated
/// modules may be linked. Validation never calls an imported function.
pub fn parse<H>(host: &H, bytes: &[u8], limits: Limits) -> Result<Module<H>, ParseError>
where
    H: Storage,
{
    module::parse_sized(host, bytes, limits, &CacheLayout::default())
}
