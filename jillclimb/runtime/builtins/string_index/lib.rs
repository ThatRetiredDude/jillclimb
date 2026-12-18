//! An immutable radix index in the space of each existing string record.
//! The most recently inserted string is the root. Rolling back a root
//! recovers the old index without rewriting earlier records.
#![no_std]

use core::convert::Infallible;
use core::num::NonZeroU32;

use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_utf16::EncodedUnits;
use jillclimb_value::StringId;

const FOLDED_BITS: usize = 10;
const HIGH_BITS: usize = 4;
const DEPTH: usize = FOLDED_BITS + HIGH_BITS;
const OFFSET_BASIS: u32 = 2_166_136_261;
const FACTOR: u32 = 16_777_619;

/// A prefix of the physical UTF-16 store. The same polynomial is used by
/// live interning so a restored index retains its exact lookup paths.
#[derive(Clone, Copy)]
pub struct Digest(u32);

impl Digest {
    pub const EMPTY: Self = Self(OFFSET_BASIS);

    pub fn extend(&mut self, units: &[u16]) {
        self.0 = units.iter().copied().fold(self.0, extend_hash);
    }

    /// H(a ++ b) = H(b) + (H(a) - seed) * factor^len(b), modulo 2^32.
    /// Both endpoints are computed locally, never trusted from the image.
    pub const fn suffix(self, prefix: Self, len: u32) -> Self {
        let prior = prefix.0.wrapping_sub(OFFSET_BASIS);
        Self(
            self.0
                .wrapping_sub(prior.wrapping_mul(FACTOR.wrapping_pow(len))),
        )
    }

    /// Build the live links in insertion order. A full bucket only needs
    /// its newest predecessor. Older entries matter for uniqueness, not
    /// linkage: if comparisons exhaust the linear allowance, the caller
    /// must prove uniqueness separately before publishing the heap.
    pub fn rebuild<'a, E, F>(
        self,
        text: &[u16],
        mut next: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Index, &'a [u16])>,
        remaining: &mut usize,
        mut check: impl FnMut() -> Result<(), F>,
    ) -> Result<Option<Index>, F>
    where
        F: From<Fault<E>>,
    {
        let mut root = Index {
            hash: self.0,
            links: [None; DEPTH + 1],
        };
        let mut shared = 0;
        while let Some(id) = next {
            check()?;
            let (older, candidate) = read(id).ok_or(Fault::InvalidState)?;
            *remaining = remaining.saturating_sub(1);
            if self.0 == older.hash && text.len() == candidate.len() {
                *remaining = remaining.saturating_sub(text.len().div_ceil(256));
                if *remaining != 0 && equal(text, candidate, &mut |_| check())? {
                    return Ok(None);
                }
            }
            next = root.inherit(id, older, &mut shared)?;
            if *remaining == 0 && root.links.last().is_some_and(Option::is_some) {
                break;
            }
        }
        Ok(Some(root))
    }
}

/// For each bucket bit, retain the newest older string whose bucket first
/// differs at that bit, starting with the low bit. The final link is the
/// previous string in the same bucket. A link encodes a slot index plus one.
#[derive(Clone, Copy)]
pub struct Index {
    hash: u32,
    links: [Option<NonZeroU32>; DEPTH + 1],
}

impl Index {
    /// Different hashes rule out a duplicate, but equal hashes do not prove one.
    pub const fn fingerprint(&self) -> u32 {
        self.hash
    }

    /// A retained spelling is already unique. Its hash survives relocation,
    /// even when its original prefix has been collected.
    pub fn rebuild<'a>(
        &self,
        next: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
        work: impl FnMut() -> Result<(), Fault<Infallible>>,
    ) -> Result<Self, Fault<Infallible>> {
        Digest(self.hash)
            .rebuild(&[], next, read, &mut 0, work)?
            .ok_or(Fault::InvalidState)
    }

    /// Follow a single path and construct the new root if absent. Links
    /// leading away from the path are inherited from the previous root
    /// of each subtree. Only an exact comparison establishes identity.
    pub fn search<'a, E, F>(
        prefix: Option<(&Self, &[u16])>,
        text: &[u16],
        next: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
        mut work: impl FnMut(usize) -> Result<(), F>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
    {
        // A prefix is an existing immutable string. Its polynomial
        // state is the starting state for the suffix. Wrapping is intentional.
        let (mut hash, head) = if let Some((prefix, units)) = prefix {
            (prefix.hash, units)
        } else {
            (OFFSET_BASIS, &[][..])
        };
        for chunk in text.chunks(256) {
            work(chunk.len())?;
            for &unit in chunk {
                hash = extend_hash(hash, unit);
            }
        }
        Self::walk(hash, next, read, work, |candidate, work| {
            let Some((start, tail)) = candidate.split_at_checked(head.len()) else {
                return Ok(false);
            };
            Ok(tail.len() == text.len() && equal(head, start, work)? && equal(text, tail, work)?)
        })
    }

    /// Look up a decoded operand without staging it in writable heap space.
    /// The iterator and its clones borrow the same immutable code units.
    pub fn find_iter<'a>(
        text: &(impl ExactSizeIterator<Item = u16> + Clone),
        root: StringId,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
        work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Option<StringId>, Fault<Infallible>> {
        Ok(match Self::locate(text, Some(root), read, work)? {
            Placement::Existing(id) => Some(id),
            Placement::Vacant(_) => None,
        })
    }

    /// A miss retains only the hash of this immutable UTF-16 source.
    /// Its index links would belong to the current heap view.
    pub fn probe<'text, 'heap>(
        text: EncodedUnits<'text>,
        root: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'heap Self, &'heap [u16])>,
        work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Probe<'text>, Fault<Infallible>> {
        Ok(match Self::locate(&text.units(), root, read, work)? {
            Placement::Existing(id) => Probe::Existing(id),
            Placement::Vacant(index) => Probe::Copy(Spelling {
                text,
                hash: index.hash,
            }),
        })
    }

    fn locate<'a>(
        text: &(impl ExactSizeIterator<Item = u16> + Clone),
        root: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
        mut work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Placement, Fault<Infallible>> {
        let mut hash = OFFSET_BASIS;
        let mut units = text.clone();
        let len = text.len();
        for _ in 0..len {
            work(1)?;
            hash = extend_hash(hash, units.next().ok_or(Fault::InvalidState)?);
        }
        if units.next().is_some() {
            return Err(Fault::InvalidState);
        }
        Self::walk(hash, root, read, work, |candidate, work| {
            if candidate.len() != len {
                return Ok(false);
            }
            let mut units = text.clone();
            for &unit in candidate {
                work(1)?;
                if units.next().ok_or(Fault::InvalidState)? != unit {
                    return Ok(false);
                }
            }
            if units.next().is_some() {
                return Err(Fault::InvalidState);
            }
            Ok(true)
        })
    }

    /// Hash and compare a newly rendered string in bounded pieces. The
    /// candidate and partial index stay private across a credit wait.
    pub async fn search_funded<'a, H>(
        host: &H,
        budget: &mut Budget,
        text: &[u16],
        mut next: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
    ) -> Result<Placement, Fault<H::Error>>
    where
        H: Host,
    {
        let mut hash = OFFSET_BASIS;
        for chunk in text.chunks(256) {
            budget.charge_fuel(host, chunk.len()).await?;
            for &unit in chunk {
                hash = extend_hash(hash, unit);
            }
        }
        let mut root = Self {
            hash,
            links: [None; DEPTH + 1],
        };
        let mut shared = 0;
        while let Some(id) = next {
            budget.charge_fuel(host, 1).await?;
            let (older, candidate) = read(id).ok_or(Fault::InvalidState)?;
            if hash == older.hash && text.len() == candidate.len() {
                let mut equal = true;
                let mut rest = candidate;
                for left in text.chunks(256) {
                    budget.charge_fuel(host, left.len()).await?;
                    let (right, tail) = rest
                        .split_at_checked(left.len())
                        .ok_or(Fault::InvalidState)?;
                    if left != right {
                        equal = false;
                        break;
                    }
                    rest = tail;
                }
                if equal {
                    return Ok(Placement::Existing(id));
                }
            }
            next = root.inherit(id, older, &mut shared)?;
        }
        Ok(Placement::Vacant(root))
    }

    fn walk<'a, E, F, W>(
        hash: u32,
        mut next: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Self, &'a [u16])>,
        mut work: W,
        matches: impl Fn(&[u16], &mut W) -> Result<bool, F>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
        W: FnMut(usize) -> Result<(), F>,
    {
        let mut root = Self {
            hash,
            links: [None; DEPTH + 1],
        };
        let mut shared = 0;
        while let Some(id) = next {
            work(1)?;
            let (older, candidate) = read(id).ok_or(Fault::InvalidState)?;
            if hash == older.hash && matches(candidate, &mut work)? {
                return Ok(Placement::Existing(id));
            }
            next = root.inherit::<E>(id, older, &mut shared)?;
        }
        Ok(Placement::Vacant(root))
    }

    fn inherit<E>(
        &mut self,
        id: StringId,
        older: &Self,
        shared: &mut usize,
    ) -> Result<Option<StringId>, Fault<E>> {
        // Keep the original ten-bit path, which folds in the high bits
        // of UTF-16 units. Split a former bucket by the top four hash
        // bits. These links only skip records a full comparison rejects.
        let diff = self.hash ^ older.hash;
        let folded = diff ^ (diff >> (2 * FOLDED_BITS));
        let prefix = (folded ^ (folded >> FOLDED_BITS)) & ((1 << FOLDED_BITS) - 1);
        let bits = prefix | ((diff >> (32 - HIGH_BITS)) << FOLDED_BITS);
        let bit = usize::try_from(bits.trailing_zeros())
            .map_err(|_| Fault::Overflow)?
            .min(DEPTH);
        let inherited = older.links.get(*shared..bit).ok_or(Fault::InvalidState)?;
        for (dst, src) in self
            .links
            .get_mut(*shared..bit)
            .ok_or(Fault::InvalidState)?
            .iter_mut()
            .zip(inherited)
        {
            *dst = *src;
        }
        let link = self.links.get_mut(bit).ok_or(Fault::InvalidState)?;
        // On a bucket collision retain only the newest predecessor.
        if link.is_none() {
            *link = NonZeroU32::new(id.index().checked_add(1).ok_or(Fault::Overflow)?);
        }
        *shared = bit.checked_add(1).ok_or(Fault::Overflow)?.min(DEPTH);
        Ok(match *older.links.get(bit).ok_or(Fault::InvalidState)? {
            Some(encoded) => {
                let index = encoded.get().checked_sub(1).ok_or(Fault::InvalidState)?;
                if index >= id.index() {
                    return Err(Fault::InvalidState);
                }
                Some(StringId::new(index))
            }
            None => None,
        })
    }
}

pub enum Placement {
    Existing(StringId),
    Vacant(Index),
}

pub enum Probe<'a> {
    Existing(StringId),
    Copy(Spelling<'a>),
}

pub struct Spelling<'a> {
    text: EncodedUnits<'a>,
    hash: u32,
}

impl Spelling<'_> {
    /// Initialize exactly this source in one pass. Compare collisions and
    /// build all links from the newly borrowed view.
    pub fn stage<'a>(
        self,
        tail: &mut [u16],
        root: Option<StringId>,
        read: impl Fn(StringId) -> Option<(&'a Index, &'a [u16])>,
        mut work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Placement, Fault<Infallible>> {
        let units = self.text.units();
        if units.len() != tail.len() {
            return Err(Fault::Capacity);
        }
        for (slot, unit) in tail.iter_mut().zip(units) {
            work(1)?;
            *slot = unit;
        }
        Index::walk(self.hash, root, read, work, |candidate, work| {
            equal(tail, candidate, work)
        })
    }
}

fn extend_hash(hash: u32, unit: u16) -> u32 {
    hash.wrapping_add(u32::from(unit)).wrapping_mul(FACTOR)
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
