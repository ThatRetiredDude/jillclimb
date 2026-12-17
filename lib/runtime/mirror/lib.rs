//! Identity and transfer permissions for a memory mirrored between interpreters.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

/// Store address of the native memory, independent of imports and exports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryId(pub usize);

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

/// Only publication of local writes may modify native bytes.
pub enum MirrorTransfer<'a> {
    Initialize(&'a [u8]),
    Refresh {
        source: &'a [u8],
        modified: Range<usize>,
    },
    Publish(&'a mut [u8]),
}
