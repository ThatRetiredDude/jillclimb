//! Shared identities for retained code, module scopes and their heap without coupling
//! lexical cursors to the object store or objects to realm permissions.
#![no_std]
#![forbid(unsafe_code)]

use climb_identity::{Identity, Issuer};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_policy::Account;
use jillclimb_value::CodeId;

static REGISTRIES: Issuer = Issuer::new();

/// A real script or module in this store. Generated and adapter code may
/// never appear as the referrer of an import.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScriptOrModule(CodeId);

impl ScriptOrModule {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.0 = CodeId(gc.index(Space::Program, self.code().0)?);
        Ok(())
    }

    pub const fn code(self) -> CodeId {
        self.0
    }
}

/// The environment index needs the identity of its heap, never access to
/// the heap or the underlying key used for other object operations.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ModuleHeap(Identity);

impl ModuleHeap {
    pub const fn new(owner: Identity) -> Self {
        Self(owner)
    }
}

/// Only the heap holding the original identity can grant a scope link.
/// A comparable heap key alone does not identify the payer.
#[derive(Clone, Copy)]
pub struct ScopeOwner {
    heap: ModuleHeap,
    results: ResultSlots,
    payer: Account,
}

impl ScopeOwner {
    pub const fn new(owner: Identity, cursor: Identity, payer: Account) -> Self {
        Self {
            heap: ModuleHeap::new(owner),
            results: ResultSlots(cursor),
            payer,
        }
    }

    pub const fn results(self) -> ResultSlots {
        self.results
    }

    /// Renew with the linked heap under the same collection plan.
    pub fn relocate(self, gc: &mut Gc<'_>) -> GcResult<Self> {
        Ok(Self {
            results: ResultSlots(gc.cursor_owner(self.results.0)?),
            ..self
        })
    }

    pub const fn heap(self) -> ModuleHeap {
        self.heap
    }

    pub const fn payer(self) -> Account {
        self.payer
    }
}

/// Promise coordinates expire when the heap compacts. Registry links
/// still use the durable heap identity.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ResultSlots(Identity);

/// Borrow the current generation until the selected slot is resolved.
#[derive(Clone, Copy)]
pub struct CurrentResults<'a>(&'a Identity);

impl<'a> CurrentResults<'a> {
    pub const fn new(cursor: &'a Identity) -> Self {
        Self(cursor)
    }

    pub fn accepts(self, slots: ResultSlots) -> bool {
        *self.0 == slots.0
    }
}

/// Only the issuing table can link its local code indices to heap objects.
/// Clients may retain a registry for comparison without gaining this grant.
#[derive(Clone, Copy)]
pub struct Registration {
    registry: Registry,
    payer: Account,
}

impl Registration {
    pub fn issue(payer: Account) -> Option<Self> {
        Some(Self {
            registry: Registry::issue()?,
            payer,
        })
    }

    pub const fn registry(&self) -> &Registry {
        &self.registry
    }

    pub const fn payer(&self) -> Account {
        self.payer
    }
}

/// Code indices cannot authorize another table, even one restored from
/// the same snapshot. Only a live table retains its original identity.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Registry(Identity);

impl Registry {
    pub fn issue() -> Option<Self> {
        REGISTRIES.issue().map(Self)
    }

    pub const fn row(self) -> RowOwner {
        RowOwner(self.0.stamp())
    }

    pub fn owns(self, owner: RowOwner) -> bool {
        self.0.matches(&REGISTRIES, owner.0)
    }
}

/// A compact program-row stamp from the permanent registry issuer.
#[derive(Clone, Copy)]
pub struct RowOwner(climb_identity::Stamp);

/// Called by the program registry only after resolving the defining row.
pub const fn source(id: CodeId) -> ScriptOrModule {
    ScriptOrModule(id)
}
