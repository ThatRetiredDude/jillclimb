//! Realm permission to request dynamic module loading.
#![no_std]

/// A realm samples this decision once at creation or restore. It stays
/// fixed across callbacks and suspension and is never serialized. Each
/// actual load still needs a separate resolver grant.
pub trait ImportPermission: Sync {
    fn granted(&self) -> bool;
}

/// Select the permission provider for new and restored realms.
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
