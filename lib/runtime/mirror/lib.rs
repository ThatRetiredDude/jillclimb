//! Identity and transfer permissions for a memory mirrored between interpreters.
#![no_std]
#![forbid(unsafe_code)]

use core::marker::PhantomData;
use core::num::NonZeroUsize;
use core::ops::Range;

/// Observe and retain a stop in the runtime that lent the mirror.
pub trait MirrorPayer: Send {
    fn stopped(&mut self) -> bool;
}

impl<P: MirrorPayer + ?Sized> MirrorPayer for &mut P {
    fn stopped(&mut self) -> bool {
        P::stopped(*self)
    }
}

/// Standalone host storage has no originating dispatch.
impl MirrorPayer for () {
    fn stopped(&mut self) -> bool {
        false
    }
}

/// Store address of the native memory, independent of imports and exports.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct MemoryId(NonZeroUsize);

impl core::fmt::Debug for MemoryId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("MemoryId")
    }
}

impl MemoryId {
    pub const fn address(self) -> usize {
        !self.0.get()
    }
}

/// Identity of one locally owned block. Shared views can grow while
/// retaining the original backing store identity.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct MirrorId {
    owner: u32,
    view: u32,
}

impl MirrorId {
    /// Aliases are always allocated after the original block.
    pub const fn new(owner: u32, view: u32) -> Option<Self> {
        if view < owner {
            None
        } else {
            Some(Self { owner, view })
        }
    }

    pub const fn owner(self) -> u32 {
        self.owner
    }

    pub const fn view(self) -> u32 {
        self.view
    }

    pub const fn is_original(self) -> bool {
        self.view == self.owner
    }

    pub const fn extends(self, previous: Self) -> bool {
        self.owner == previous.owner && self.view > previous.view
    }
}

/// Permission to discard one private view after native growth. The
/// borrowed identity confines the permission to the issuing callback.
pub struct ObsoleteMirror<'a> {
    memory: MemoryId,
    view: &'a MirrorId,
}

impl ObsoleteMirror<'_> {
    pub fn matches(self, memory: Option<MemoryId>, view: MirrorId) -> bool {
        memory == Some(self.memory) && view.is_original() && *self.view == view
    }
}

/// A deferred reply holding the JavaScript retirement loan. Its issuing
/// callback cannot replace it with an immediate success.
pub struct PreparedRetirement<'view, T>(T, PhantomData<&'view MirrorId>);

/// Native updates never grant the mirror write access to their source.
pub enum MirrorTransfer<'a> {
    Initialize(&'a [u8]),
    Refresh {
        source: &'a [u8],
        modified: Range<usize>,
    },
    /// The old shared prefix has no pending native writes. Its local
    /// dirty flag must survive the first refresh of the hidden suffix.
    Extend {
        suffix: &'a [u8],
        previous: usize,
    },
}

/// Only the interpreter libraries select a live memory or decode a saved
/// peer. Re-export the identity to embedders without its constructor.
pub const fn memory_id(address: usize) -> Option<MemoryId> {
    // No slice can expose index usize::MAX. Reserve the impossible
    // address for an absent binding without charging a second word.
    match NonZeroUsize::new(!address) {
        Some(encoded) => Some(MemoryId(encoded)),
        None => None,
    }
}

/// Issue only after checking both the private peer and its growth epoch.
pub const fn obsolete(memory: MemoryId, view: &MirrorId) -> ObsoleteMirror<'_> {
    ObsoleteMirror { memory, view }
}

/// Keep the checked reply opaque until the native peer is released.
pub fn prepare<'view, T, E>(
    permission: ObsoleteMirror<'view>,
    check: impl FnOnce(ObsoleteMirror<'view>) -> Result<T, E>,
) -> Result<PreparedRetirement<'view, T>, E> {
    Ok(PreparedRetirement(check(permission)?, PhantomData))
}

/// Require the reply prepared with this callback's permission.
pub fn retire<T, E>(
    memory: MemoryId,
    view: MirrorId,
    release: impl for<'v> FnOnce(ObsoleteMirror<'v>) -> Result<PreparedRetirement<'v, T>, E>,
) -> Result<T, E> {
    Ok(release(obsolete(memory, &view))?.0)
}
