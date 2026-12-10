//! Backward links for ordinary property lookup. Every link skips only
//! properties known to differ in a prefix of the key's hash. The caller
//! still compares exact keys and keeps the original list for enumeration.
#![no_std]

use core::error::Error;
use core::fmt;
use core::num::NonZeroU16;
use core::ops::ControlFlow;

use jillclimb_value::PropertyKey;

// Use individual high bits in short lists and pairs deeper in the
// index to avoid long runs in the same bucket on large objects.
const PREFIXES: [u32; 8] = [1, 2, 3, 4, 6, 8, 10, 12];

/// Each link is a backward slot distance from the previous property,
/// plus one. The links fit inside the existing opaque heap record.
/// A link may stop short when a longer hop is not representable.
#[derive(Clone, Copy)]
pub struct Links([Option<NonZeroU16>; PREFIXES.len()]);

impl Links {
    pub const EMPTY: Self = Self([None; PREFIXES.len()]);

    /// Construct the links for an unpublished property, one checked record
    /// at a time. Only a completed walk returns the new links.
    pub const fn prepend(key: PropertyKey, previous: Option<u32>) -> ControlFlow<Self, Builder> {
        let Some(first) = previous else {
            return ControlFlow::Break(Self::EMPTY);
        };
        ControlFlow::Continue(Builder {
            links: Self::EMPTY,
            key,
            first,
            current: first,
            distance: NonZeroU16::MIN,
            filled: 0,
        })
    }

    /// Continue toward any older match, including a hash collision.
    pub fn next(
        self,
        key: PropertyKey,
        candidate: PropertyKey,
        previous: Option<u32>,
    ) -> Result<Option<u32>, InvalidLink> {
        self.predecessor(previous, shared_prefixes(candidate, key))
    }

    fn predecessor(self, previous: Option<u32>, shared: usize) -> Result<Option<u32>, InvalidLink> {
        let Some(level) = shared.checked_sub(1) else {
            return Ok(previous);
        };
        let Some(hop) = self.0.get(level).ok_or(InvalidLink)? else {
            return Ok(None);
        };
        let distance = u32::from(hop.get()).checked_sub(1).ok_or(InvalidLink)?;
        let next = previous
            .and_then(|slot| slot.checked_sub(distance))
            .ok_or(InvalidLink)?;
        Ok(Some(next))
    }
}

/// An unfinished link table. Each step consumes its candidate position.
pub struct Builder {
    links: Links,
    key: PropertyKey,
    first: u32,
    current: u32,
    distance: NonZeroU16,
    filled: usize,
}

impl Builder {
    /// Meter this visit and check the record's owner and strictly decreasing
    /// predecessor in the same storage view used for the rest of the walk.
    pub const fn index(&self) -> u32 {
        self.current
    }

    pub fn visit(
        mut self,
        candidate: PropertyKey,
        earlier: Option<u32>,
        older: Links,
    ) -> Result<ControlFlow<Links, Self>, InvalidLink> {
        let shared = shared_prefixes(candidate, self.key);
        if shared > self.filled {
            self.links
                .0
                .get_mut(self.filled..shared)
                .ok_or(InvalidLink)?
                .fill(Some(self.distance));
            self.filled = shared;
            if shared == PREFIXES.len() {
                return Ok(ControlFlow::Break(self.links));
            }
        }
        // All unresolved prefixes are longer than the shared prefix.
        // A skipped key cannot match any of them.
        let Some(next) = older.predecessor(earlier, shared)? else {
            return Ok(ControlFlow::Break(self.links));
        };
        if next >= self.current {
            return Err(InvalidLink);
        }
        let delta = self.first.checked_sub(next).ok_or(InvalidLink)?;
        let Some(hop) = u16::try_from(delta)
            .ok()
            .and_then(|delta| NonZeroU16::MIN.checked_add(delta))
        else {
            // Resume these walks from a checked, representable slot.
            // It need not share the prefix, so every visit recomputes it.
            self.links
                .0
                .get_mut(self.filled..)
                .ok_or(InvalidLink)?
                .fill(Some(self.distance));
            return Ok(ControlFlow::Break(self.links));
        };
        self.distance = hop;
        self.current = next;
        Ok(ControlFlow::Continue(self))
    }
}

/// Link metadata disagrees with the positions of the preceding properties.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidLink;

impl fmt::Display for InvalidLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid backward property link")
    }
}

impl Error for InvalidLink {}

fn shared_prefixes(a: PropertyKey, b: PropertyKey) -> usize {
    let bits = (hash(a) ^ hash(b)).leading_zeros();
    PREFIXES.partition_point(|&width| width <= bits)
}

const fn hash(key: PropertyKey) -> u32 {
    let id = match key {
        PropertyKey::String(id) => id.index(),
        PropertyKey::Symbol(id) => !id.index(),
    };
    // Multiplicative hashing modulo 2^32 distributes adjacent slot IDs.
    id.wrapping_mul(0x9e37_79b9)
}
