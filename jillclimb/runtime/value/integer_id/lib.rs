//! Integer identities and the compressed representation of host roots.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};

// A tagged Value has fifteen payload bytes. Keep all 32 slot bits and
// all significant address bits. The issuer's alignment supplies sixteen
// known zero bits, leaving forty bits for a nonwrapping counter.
const _: usize = size_of::<u64>() - size_of::<usize>();
const SERIAL_BYTES: usize = 11;
const MAX_NUMBERING: u64 = (1 << 40) - 1;
static INTEGER_SPACES: IntegerIssuer = IntegerIssuer(IntegerCounter::new());

/// A permanent issuer distinguishes separately linked interpreter images.
#[repr(align(65536))]
pub struct IntegerIssuer(pub IntegerCounter);

impl IntegerIssuer {
    /// The image providing this static must outlive all its values.
    pub const LOCAL: &Self = &INTEGER_SPACES;

    pub fn issue(&'static self) -> Option<BigIntSpace> {
        let number = self
            .0
            .serial
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(1).filter(|next| *next <= MAX_NUMBERING)
            })
            .ok()?;
        Some(BigIntSpace {
            issuer: self,
            number,
        })
    }
}

/// Keep the counter private and initialize the aligned issuer in static storage.
#[derive(Default)]
pub struct IntegerCounter {
    serial: AtomicU64,
}

impl IntegerCounter {
    pub const fn new() -> Self {
        Self {
            serial: AtomicU64::new(0),
        }
    }
}

/// One numbering of one integer table. Never persist this process-local
/// identity. Restore and moving collection each choose a fresh numbering.
#[derive(Clone, Copy)]
pub struct BigIntSpace {
    issuer: &'static IntegerIssuer,
    number: u64,
}

impl BigIntSpace {
    pub fn fresh() -> Option<Self> {
        INTEGER_SPACES.issue()
    }

    pub const fn issuer(self) -> &'static IntegerIssuer {
        self.issuer
    }

    pub fn id(self, index: u32) -> BigIntId {
        if index == 0 {
            BigIntId::ZERO
        } else {
            let pointer = ptr::from_ref(self.issuer).addr().to_le_bytes();
            let mut address = [0; size_of::<u64>()];
            for (byte, source) in address.iter_mut().zip(pointer) {
                *byte = source;
            }
            let [_, _, a2, a3, a4, a5, a6, a7] = address;
            let [n0, n1, n2, n3, n4, _, _, _] = self.number.to_le_bytes();
            BigIntId {
                index: index.to_ne_bytes(),
                serial: [a2, a3, a4, a5, a6, a7, n0, n1, n2, n3, n4],
            }
        }
    }
}

impl PartialEq for BigIntSpace {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.issuer, other.issuer) && self.number == other.number
    }
}
impl Eq for BigIntSpace {}

/// Keep the serial byte-aligned so a tagged Value still fits in two words.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct BigIntId {
    index: [u8; size_of::<u32>()],
    serial: [u8; SERIAL_BYTES],
}

impl BigIntId {
    pub const ZERO: Self = Self {
        index: 0u32.to_ne_bytes(),
        serial: [0; SERIAL_BYTES],
    };

    pub const fn index(self) -> u32 {
        u32::from_ne_bytes(self.index)
    }

    pub fn same_space(self, other: Self) -> bool {
        self.serial == other.serial
    }

    pub fn belongs_to(self, space: Option<BigIntSpace>) -> bool {
        self == Self::ZERO || space.is_some_and(|owner| owner.id(self.index()) == self)
    }
}

impl fmt::Debug for BigIntId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("BigIntId").field(&self.index()).finish()
    }
}

impl core::hash::Hash for BigIntId {
    fn hash<H>(&self, state: &mut H)
    where
        H: core::hash::Hasher,
    {
        self.index().hash(state);
    }
}

/// Dense root banks share a numbering. A bank is populated only from
/// issued values. Keep its entries private and switch banks atomically.
#[derive(Clone, Copy)]
pub struct IntegerBank([u8; SERIAL_BYTES]);

impl IntegerBank {
    pub const EMPTY: Self = Self(BigIntId::ZERO.serial);

    pub fn admit(&mut self, id: BigIntId) -> Option<IntegerSlot> {
        if id != BigIntId::ZERO {
            if self.0 != Self::EMPTY.0 && self.0 != id.serial {
                return None;
            }
            self.0 = id.serial;
        }
        Some(IntegerSlot(id.index()))
    }

    pub const fn read(self, slot: IntegerSlot) -> BigIntId {
        if slot.0 == 0 {
            BigIntId::ZERO
        } else {
            BigIntId {
                index: slot.0.to_ne_bytes(),
                serial: self.0,
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct IntegerSlot(u32);
