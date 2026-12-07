//! Backward links for ordinary property lookup. Every link skips only
//! properties known to differ in a prefix of the key's hash. The caller
//! still compares exact keys and keeps the original list for enumeration.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_policy::Fault;
use jillclimb_value::PropertyKey;

const BITS: usize = 8;
const END: u8 = u8::MAX;

/// Byte distances from the previous property for prefix lengths 1..=8.
/// A link may stop short when a longer hop is not representable.
#[derive(Clone, Copy)]
pub struct Links([u8; BITS]);

impl Links {
    pub const EMPTY: Self = Self([END; BITS]);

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
            let shared = shared_bits::<E>(candidate, key)?;
            if shared > filled {
                links
                    .0
                    .get_mut(filled..shared)
                    .ok_or(Fault::InvalidState)?
                    .fill(distance);
                filled = shared;
                if filled == BITS {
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
            let delta = first.checked_sub(next).ok_or(Fault::InvalidState)?;
            if delta >= u32::from(END) {
                // Resume these walks from a checked, representable slot.
                // It need not share the prefix, so every visit recomputes it.
                links
                    .0
                    .get_mut(filled..)
                    .ok_or(Fault::InvalidState)?
                    .fill(distance);
                break;
            }
            distance = u8::try_from(delta).map_err(|_| Fault::Overflow)?;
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
        self.predecessor(previous, shared_bits(candidate, key)?)
    }

    fn predecessor<E>(self, previous: Option<u32>, shared: usize) -> Result<Option<u32>, Fault<E>> {
        let Some(bit) = shared.checked_sub(1) else {
            return Ok(previous);
        };
        let distance = *self.0.get(bit).ok_or(Fault::InvalidState)?;
        if distance == END {
            return Ok(None);
        }
        let next = previous
            .and_then(|slot| slot.checked_sub(u32::from(distance)))
            .ok_or(Fault::InvalidState)?;
        Ok(Some(next))
    }
}

fn shared_bits<E>(a: PropertyKey, b: PropertyKey) -> Result<usize, Fault<E>> {
    let shared = (hash(a) ^ hash(b)).leading_zeros();
    Ok(usize::try_from(shared)
        .map_err(|_| Fault::Overflow)?
        .min(BITS))
}

const fn hash(key: PropertyKey) -> u32 {
    let id = match key {
        PropertyKey::String(id) => id.index(),
        PropertyKey::Symbol(id) => !id.index(),
    };
    // Multiplicative hashing modulo 2^32 distributes adjacent slot IDs.
    id.wrapping_mul(0x9e37_79b9)
}
