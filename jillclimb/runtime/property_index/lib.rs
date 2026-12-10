//! Backward links for ordinary property lookup. Every link skips only
//! properties known to differ in a prefix of the key's hash. The caller
//! still compares exact keys and keeps the original list for enumeration.
#![no_std]

use jillclimb_policy::Fault;
use jillclimb_value::PropertyKey;

const NEAR: usize = 4;

/// Distances from the predecessor for 1, 2, 4 and 7 shared hash bits.
/// The 11-bit link uses a full slot index. It can skip interleaved writes
/// to other objects without changing the size of a heap slot.
#[derive(Clone, Copy)]
pub struct Links {
    near: [u16; NEAR],
    far: u32,
}

impl Links {
    pub const EMPTY: Self = Self {
        near: [u16::MAX; NEAR],
        far: u32::MAX,
    };

    /// Build in the unpublished record. The visitor meters each candidate
    /// and checks its owner and its strictly decreasing predecessor.
    pub fn prepend<E, F>(
        key: PropertyKey,
        previous: Option<u32>,
        mut visit: impl FnMut(u32) -> Result<(PropertyKey, Option<u32>, Self), F>,
    ) -> Result<Self, F>
    where
        F: From<Fault<E>>,
    {
        let mut links = Self::EMPTY;
        let Some(first) = previous else {
            return Ok(links);
        };
        let mut current = first;
        let mut distance = 0;
        let mut filled = 0;
        loop {
            let (candidate, earlier, older) = visit(current)?;
            let shared = levels(candidate, key);
            if shared > filled {
                let end = shared.min(NEAR);
                links
                    .near
                    .get_mut(filled..end)
                    .ok_or(Fault::InvalidState)?
                    .fill(distance);
                filled = end;
                if shared > NEAR {
                    links.far = current;
                    break;
                }
            }
            // All unresolved prefixes are longer than the shared prefix.
            // A skipped key cannot match any of them.
            let Some(next) = older.predecessor::<E>(earlier, shared)? else {
                break;
            };
            if next >= current {
                return Err(Fault::InvalidState.into());
            }
            if filled < NEAR {
                let delta = first.checked_sub(next).ok_or(Fault::InvalidState)?;
                if delta >= u32::from(u16::MAX) {
                    // Resume short walks at the last representable candidate.
                    // Continue building the unrestricted link separately.
                    links
                        .near
                        .get_mut(filled..)
                        .ok_or(Fault::InvalidState)?
                        .fill(distance);
                    filled = NEAR;
                } else {
                    distance = u16::try_from(delta).map_err(|_| Fault::Overflow)?;
                }
            }
            current = next;
        }
        Ok(links)
    }

    /// Continue toward any older match, including a hash collision.
    pub fn next<E>(
        self,
        key: PropertyKey,
        candidate: PropertyKey,
        previous: Option<u32>,
    ) -> Result<Option<u32>, Fault<E>> {
        self.predecessor(previous, levels(candidate, key))
    }

    fn predecessor<E>(self, previous: Option<u32>, shared: usize) -> Result<Option<u32>, Fault<E>> {
        let Some(level) = shared.checked_sub(1) else {
            return Ok(previous);
        };
        if level == NEAR {
            if self.far == u32::MAX {
                return Ok(None);
            }
            if previous.is_none_or(|p| self.far > p) {
                return Err(Fault::InvalidState);
            }
            return Ok(Some(self.far));
        }
        let distance = *self.near.get(level).ok_or(Fault::InvalidState)?;
        if distance == u16::MAX {
            return Ok(None);
        }
        let next = previous
            .and_then(|slot| slot.checked_sub(u32::from(distance)))
            .ok_or(Fault::InvalidState)?;
        Ok(Some(next))
    }
}

const fn levels(a: PropertyKey, b: PropertyKey) -> usize {
    match (hash(a) ^ hash(b)).leading_zeros() {
        0 => 0,
        1 => 1,
        2..=3 => 2,
        4..=6 => 3,
        7..=10 => 4,
        _ => 5,
    }
}

const fn hash(key: PropertyKey) -> u32 {
    let id = match key {
        PropertyKey::String(id) => id.index(),
        PropertyKey::Symbol(id) => !id.index(),
    };
    // Multiplicative hashing modulo 2^32 distributes adjacent slot IDs.
    id.wrapping_mul(0x9e37_79b9)
}
