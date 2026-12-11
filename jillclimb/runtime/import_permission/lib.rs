//! Revocable permission to request dynamic module loading.
#![no_std]

use jillclimb_policy::{Capability, Fault};

/// A synchronous permission check. Each actual load still needs a separate
/// resolver grant. Never cache this decision in bytecode or snapshots.
pub trait ImportPermission: Sync {
    fn granted(&self) -> bool;
}

/// Select the current permission provider at each check. A grant observed
/// before a callback or suspension cannot authorize subsequent work.
pub trait ImportHost: Sync {
    type Imports: ImportPermission;

    /// Recognize the dynamic `type` key. Each value still needs a
    /// resolver grant, including after a job is restored.
    const IMPORT_TYPE: bool = false;

    fn imports(&self) -> &Self::Imports;
}

/// Use in realms that cannot ask for dynamic module loads.
pub struct NoImports;

impl ImportPermission for NoImports {
    fn granted(&self) -> bool {
        false
    }
}

pub fn require<E>(permission: &impl ImportPermission) -> Result<(), Fault<E>> {
    if !permission.granted() {
        return Err(Fault::MissingCapability(Capability::ModuleLoader));
    }
    Ok(())
}
