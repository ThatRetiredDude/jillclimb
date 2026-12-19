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

/// Attribute recognition is static. Execution and conversion continuations
/// need this information even when no loader is available, but must never
/// consult the host's permission provider again.
pub trait ImportAttributes {
    const SUPPORTS_TYPE: bool;
}

impl<H: ImportHost> ImportAttributes for H {
    const SUPPORTS_TYPE: bool = H::IMPORT_TYPE;
}

/// Consent sampled at creation or restore. No guest record can grant it.
pub struct ImportGrant(());

impl ImportGrant {
    pub fn sample(host: &impl ImportHost) -> Option<Self> {
        host.imports().granted().then_some(Self(()))
    }
}

/// Use in realms that cannot ask for dynamic module loads.
pub struct NoImports;

impl ImportPermission for NoImports {
    fn granted(&self) -> bool {
        false
    }
}
