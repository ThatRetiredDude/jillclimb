//! An immutable radix index in the space of each existing string record.
//! The most recently inserted string is the root. Rolling back a root
//! recovers the old index without rewriting earlier records.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use jillclimb_policy::Fault;
use jillclimb_value::StringId;

const DEPTH: usize = 10;

/// For each bucket bit, retain the newest older string whose bucket first
/// differs at that bit, starting with the low bit. The final link is the
/// previous string in the same bucket. A link encodes a slot index plus one.
#[derive(Clone, Copy)]
pub struct Index {
    hash: u32,
    links: [Option<NonZeroU32>; DEPTH + 1],
}

impl Index {
    /// Follow a single path and construct the new root if absent. Links
    /// leading away from the path are inherited from the previous root
    /// of each subtree. Only an exact comparison establishes identity.
    pub fn search<'a, E, F>(
        prefix: Option<(&Self, &[u16])>,
        text: &[u16],
        mut next: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
        mut work: impl FnMut(usize) -> Result<(), F>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
    {
        // A prefix is an existing immutable string. Its unfinalized FNV
        // state is the starting state for the suffix. Wrapping is intentional.
        let (mut hash, head) = if let Some((prefix, units)) = prefix {
            (prefix.hash, units)
        } else {
            (2_166_136_261u32, &[][..])
        };
        for chunk in text.chunks(256) {
            work(chunk.len())?;
            for &unit in chunk {
                hash = (hash ^ u32::from(unit)).wrapping_mul(16_777_619);
            }
        }
        let mut root = Self {
            hash,
            links: [None; DEPTH + 1],
        };
        let mut shared = 0;
        while let Some(id) = next {
            work(1)?;
            let (older, candidate) = read(id).ok_or(Fault::InvalidState)?;
            if hash == older.hash
                && let Some((start, tail)) = candidate.split_at_checked(head.len())
                && tail.len() == text.len()
                && equal(head, start, &mut work)?
                && equal(text, tail, &mut work)?
            {
                return Ok(Placement::Existing(id));
            }
            // The low ten FNV bits ignore the high six bits of every
            // UTF-16 unit. XOR-fold all 32 bits to select the radix path.
            let diff = hash ^ older.hash;
            let folded = diff ^ (diff >> (2 * DEPTH));
            let bits = folded ^ (folded >> DEPTH);
            let bit = usize::try_from(bits.trailing_zeros())
                .map_err(|_| Fault::Overflow)?
                .min(DEPTH);
            let inherited = older.links.get(shared..bit).ok_or(Fault::InvalidState)?;
            for (dst, src) in root
                .links
                .get_mut(shared..bit)
                .ok_or(Fault::InvalidState)?
                .iter_mut()
                .zip(inherited)
            {
                *dst = *src;
            }
            let link = root.links.get_mut(bit).ok_or(Fault::InvalidState)?;
            // On a bucket collision retain only the newest predecessor.
            if link.is_none() {
                *link = NonZeroU32::new(id.index().checked_add(1).ok_or(Fault::Overflow)?);
            }
            shared = bit.checked_add(1).ok_or(Fault::Overflow)?.min(DEPTH);
            next = match *older.links.get(bit).ok_or(Fault::InvalidState)? {
                Some(encoded) => {
                    let index = encoded.get().checked_sub(1).ok_or(Fault::InvalidState)?;
                    if index >= id.index() {
                        return Err(Fault::InvalidState.into());
                    }
                    Some(StringId::new(index))
                }
                None => None,
            };
        }
        Ok(Placement::Vacant(root))
    }
}

pub enum Placement {
    Existing(StringId),
    Vacant(Index),
}

fn equal<F>(
    a: &[u16],
    b: &[u16],
    work: &mut impl FnMut(usize) -> Result<(), F>,
) -> Result<bool, F> {
    if a.len() != b.len() {
        return Ok(false);
    }
    for (left, right) in a.chunks(256).zip(b.chunks(256)) {
        work(left.len())?;
        if left != right {
            return Ok(false);
        }
    }
    Ok(true)
}
