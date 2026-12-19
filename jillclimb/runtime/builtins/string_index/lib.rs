//! Digital search over fingerprints, lengths and exact UTF-16 spellings.
#![no_std]

use core::convert::Infallible;
use core::num::NonZeroU32;
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_utf16::EncodedUnits;
use jillclimb_value::StringId;

const FOLDED_BITS: usize = 10;
const HIGH_BITS: usize = 4;
const DEPTH: usize = FOLDED_BITS + HIGH_BITS - 1;
// Permanent one-unit ids occupy the high end of the id range. No slot
// index plus one can reach MAX. Reserving zero as a niche keeps Route
// within the original radix allocation.
const ABSENT: NonZeroU32 = NonZeroU32::MAX;
const RADIX_LIMIT: usize = 4;
const CHUNK: usize = 256;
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

    /// Restore never rehashes an overlapping view. If the physical
    /// allowance runs out, the caller proves uniqueness with range ranks.
    pub fn rebuild<'a, E, F>(
        self,
        text: &[u16],
        last: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        growth: usize,
        verification: &mut Verification,
        mut check: impl FnMut() -> Result<(), F>,
    ) -> Result<Option<Vacancy>, F>
    where
        F: From<Fault<E>>,
    {
        let key = Key {
            hash: self.0,
            length: text.len(),
            units: text.iter().copied(),
            comparison: Comparison::Chunk,
        };
        let placement = key.walk(last, read, &mut |_| check(), Some((growth, verification)))?;
        let Placement::Vacant(index) = placement else {
            return Ok(None);
        };
        Ok(Some(index))
    }
}

/// A radix comparison never changes the reconstructed path. Unlike
/// trie splits, comparisons can draw on the whole physical store,
/// so a view can use the allowance its source did not spend.
pub struct Verification {
    remaining: usize,
    needs_ranks: bool,
}

impl Verification {
    pub const fn new(physical_units: usize) -> Self {
        Self {
            remaining: physical_units.saturating_mul(RADIX_LIMIT),
            needs_ranks: false,
        }
    }

    pub const fn needs_ranks(&self) -> bool {
        self.needs_ranks
    }

    /// Each record visits at most `RADIX_LIMIT` equal fingerprints.
    /// Allow one chunk per comparison and fund longer scans in total.
    const fn reserve_comparison(&mut self, width: usize) -> bool {
        if let Some(left) = self.remaining.checked_sub(width.saturating_sub(CHUNK)) {
            self.remaining = left;
            true
        } else {
            self.needs_ranks = true;
            false
        }
    }
}

trait Work {
    type Error;
    fn charge(&mut self, amount: usize) -> impl Future<Output = Result<(), Self::Error>>;
}

impl<E, F: FnMut(usize) -> Result<(), E>> Work for F {
    type Error = E;
    async fn charge(&mut self, amount: usize) -> Result<(), E> {
        self(amount)
    }
}

struct Fuel<'a, H>(&'a H, &'a mut Budget);

impl<H: Host> Work for Fuel<'_, H> {
    type Error = Fault<H::Error>;

    async fn charge(&mut self, amount: usize) -> Result<(), Self::Error> {
        self.1.charge_fuel(self.0, amount).await
    }
}

/// A rollback restores both roots and the allowance for reconstructing
/// exact discriminators. No committed search paths need to be repaired.
#[derive(Clone, Copy, Default)]
pub struct Roots {
    // The first differing bit only needs the latest head of each partition.
    // Keep it here, preserving the predecessor and the full hash in 60 bytes.
    radix: Option<Root>,
    opposite: Option<Root>,
    first: bool,
    trie: Option<Root>,
    credit: usize,
}

impl Roots {
    pub const EMPTY: Self = Self {
        radix: None,
        opposite: None,
        first: false,
        trie: None,
        credit: 0,
    };

    /// Distinct logical views can far exceed the physical store. Fund
    /// expensive splits from physical growth plus one chunk per record.
    pub fn bind(
        &mut self,
        id: StringId,
        vacancy: Vacancy,
        growth: usize,
        width: usize,
    ) -> Option<(Index, Root)> {
        let encoded = NonZeroU32::new(id.index().checked_add(1)?)?;
        if encoded == ABSENT {
            return None;
        }
        let root = Root(encoded);
        let mut index = vacancy.into_index();
        self.credit = self.credit.saturating_add(growth);
        match &mut index.0 {
            Route::Radix(radix) => {
                let first = radix.first();
                if first != self.first {
                    self.opposite = self.radix;
                    self.first = first;
                }
                self.radix = Some(root);
            }
            Route::Trie(trie) => {
                self.trie = Some(root);
                if matches!(trie.split, Split::Unit(..)) {
                    if let Some(remaining) = self.credit.checked_sub(width.saturating_sub(CHUNK)) {
                        self.credit = remaining;
                    } else {
                        trie.split = Split::Shared;
                        trie.parent = None;
                    }
                }
            }
        }
        Some((index, root))
    }
}

/// The published head of a radix or trie path, with the absent link excluded.
#[derive(Clone, Copy)]
pub struct Root(NonZeroU32);

impl Root {
    pub const fn id(self) -> StringId {
        StringId::new(self.0.get().saturating_sub(1))
    }
}

/// Only a fresh placement can be bound into the live search roots.
pub struct Vacancy(Index);

impl Vacancy {
    const fn into_index(self) -> Index {
        self.0
    }
}

#[derive(Clone, Copy)]
pub struct Index(Route);

#[derive(Clone, Copy)]
enum Route {
    Radix(Radix),
    Trie(Trie),
}

#[derive(Clone, Copy)]
struct Radix {
    links: [NonZeroU32; DEPTH + 1],
    hash: u32,
}

impl Radix {
    const fn path(&self) -> u32 {
        let folded = self.hash ^ (self.hash >> (2 * FOLDED_BITS));
        let prefix = (folded ^ (folded >> FOLDED_BITS)) & ((1 << FOLDED_BITS) - 1);
        prefix | ((self.hash >> (32 - HIGH_BITS)) << FOLDED_BITS)
    }

    const fn first(&self) -> bool {
        self.path() & 1 != 0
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
        let bits = (self.path() ^ older.path()) >> 1;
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
        if *link == ABSENT {
            *link = NonZeroU32::new(id.index().checked_add(1).ok_or(Fault::Overflow)?)
                .filter(|link| *link != ABSENT)
                .ok_or(Fault::Overflow)?;
        }
        *shared = bit.checked_add(1).ok_or(Fault::Overflow)?.min(DEPTH);
        Ok(match *older.links.get(bit).ok_or(Fault::InvalidState)? {
            ABSENT => None,
            encoded => {
                let index = encoded.get().checked_sub(1).ok_or(Fault::InvalidState)?;
                if index >= id.index() {
                    return Err(Fault::InvalidState);
                }
                Some(StringId::new(index))
            }
        })
    }
}

/// Every split refines one leaf. Its default outcomes are the old
/// spelling and the newly inserted spelling. A later split can replace
/// either outcome once. Only a forward edge with a matching back edge
/// in the published view is active, even after rollback and slot reuse.
#[derive(Clone, Copy)]
struct Trie {
    hash: u32,
    anchor: Option<StringId>,
    parent: Option<Edge>,
    children: [Option<StringId>; 3],
    split: Split,
    backup: Option<Root>,
}

impl Trie {
    const fn child_mut(&mut self, side: Side) -> &mut Option<StringId> {
        let [old, new, text] = &mut self.children;
        match side {
            Side::Old => old,
            Side::New => new,
            Side::Spelling => text,
        }
    }

    const fn child(&self, side: Side) -> Option<StringId> {
        let [old, new, text] = self.children;
        match side {
            Side::Old => old,
            Side::New => new,
            Side::Spelling => text,
        }
    }

    const fn needs_ranks(&self) -> bool {
        matches!(self.split, Split::Shared)
    }
}

impl Index {
    pub const fn fingerprint(&self) -> u32 {
        match &self.0 {
            Route::Radix(radix) => radix.hash,
            Route::Trie(trie) => trie.hash,
        }
    }

    /// Retained spellings are unique. Their fingerprints survive packing
    /// but splits depend on which neighbors survived. Rebuild the same
    /// bounded paths as restore, without rehashing ranges or ranking them.
    pub fn relocate<'a>(
        &self,
        text: &[u16],
        roots: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        growth: usize,
        check: impl FnMut() -> Result<(), Fault<Infallible>>,
    ) -> Result<Vacancy, Fault<Infallible>> {
        Digest(self.fingerprint())
            .rebuild(text, roots, read, growth, &mut Verification::new(0), check)?
            .ok_or(Fault::InvalidState)
    }

    pub const fn parent(&self) -> Option<StringId> {
        if let Route::Trie(Trie {
            parent: Some(edge), ..
        }) = &self.0
        {
            Some(edge.node)
        } else {
            None
        }
    }

    pub const fn link<E>(&mut self, child: &Self, id: StringId) -> Result<(), Fault<E>> {
        let (
            Route::Trie(parent),
            Route::Trie(Trie {
                parent: Some(edge), ..
            }),
        ) = (&mut self.0, &child.0)
        else {
            return Err(Fault::InvalidState);
        };
        *parent.child_mut(edge.side) = Some(id);
        Ok(())
    }

    /// A shared prefix retains its polynomial state and is not rehashed.
    pub fn search<'a, E, F>(
        prefix: Option<(&Self, &[u16])>,
        text: &[u16],
        last: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        mut work: impl FnMut(usize) -> Result<(), F>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
    {
        let (mut hash, head) = prefix.map_or((Digest::EMPTY, &[][..]), |(index, units)| {
            (Digest(index.fingerprint()), units)
        });
        for chunk in text.chunks(CHUNK) {
            work(chunk.len())?;
            hash.extend(chunk);
        }
        let length = head.len().checked_add(text.len()).ok_or(Fault::Overflow)?;
        let key = Key {
            hash: hash.0,
            length,
            units: head.iter().chain(text).copied(),
            comparison: Comparison::Chunk,
        };
        key.walk(last, read, &mut work, None)
    }

    /// Look up a decoded operand without staging it in writable heap space.
    /// The iterator and its clones borrow the same immutable code units.
    pub fn find_iter<'a>(
        text: &(impl ExactSizeIterator<Item = u16> + Clone),
        root: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Option<StringId>, Fault<Infallible>> {
        Ok(match Self::locate(text, root, read, work)? {
            Placement::Existing(id) => Some(id),
            Placement::Vacant(_) => None,
        })
    }

    /// A miss retains only the hash of this immutable UTF-16 source.
    /// Its index links would belong to the current heap view.
    pub fn probe<'text, 'heap>(
        text: EncodedUnits<'text>,
        root: Roots,
        read: impl Fn(StringId) -> SearchRow<'heap>,
        work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Probe<'text>, Fault<Infallible>> {
        Ok(match Self::locate(&text.units(), root, read, work)? {
            Placement::Existing(id) => Probe::Existing(id),
            Placement::Vacant(index) => Probe::Copy(Spelling {
                text,
                hash: index.0.fingerprint(),
            }),
        })
    }

    fn locate<'a>(
        text: &(impl ExactSizeIterator<Item = u16> + Clone),
        root: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        mut work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Placement, Fault<Infallible>> {
        let mut hash = OFFSET_BASIS;
        let mut units = text.clone();
        let len = declared_units(text)?;
        for _ in 0..len {
            work(1)?;
            hash = extend_hash(hash, units.next().ok_or(Fault::InvalidState)?);
        }
        if units.next().is_some() {
            return Err(Fault::InvalidState);
        }

        let key = Key {
            hash,
            length: len,
            units: text.clone(),
            comparison: Comparison::Unit,
        };
        key.walk(root, read, &mut work, None)
    }

    /// Do not publish the insertion point while credit is outstanding.
    pub async fn search_funded<'a, H>(
        host: &H,
        budget: &mut Budget,
        text: &[u16],
        last: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
    ) -> Result<Placement, Fault<H::Error>>
    where
        H: Host,
    {
        let mut hash = Digest::EMPTY;
        for chunk in text.chunks(CHUNK) {
            budget.charge_fuel(host, chunk.len()).await?;
            hash.extend(chunk);
        }
        let key = Key {
            hash: hash.0,
            length: text.len(),
            units: text.iter().copied(),
            comparison: Comparison::Chunk,
        };
        let mut work = Fuel(host, budget);
        let place = pin!(key.radix(last, &read, &mut work, None)).await?;
        match place {
            Some(place) => Ok(place),
            None => pin!(key.trie(last, &read, &mut work, None)).await,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Side {
    Old,
    New,
    Spelling,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Edge {
    node: StringId,
    side: Side,
}

#[derive(Clone, Copy)]
enum Split {
    Anchor,
    Hash(u32),
    Length(u32),
    Unit(u32, u16),
    Shared,
}

/// A unit from the incoming key. A disagreement excludes another
/// spelling without seeking or replaying the incoming iterator.
#[derive(Clone, Copy)]
struct Witness {
    at: u32,
    unit: u16,
    mask: u16,
}

impl Witness {
    fn agrees<E>(self, text: &[u16]) -> Result<bool, Fault<E>> {
        let at = usize::try_from(self.at).map_err(|_| Fault::Overflow)?;
        Ok(*text.get(at).ok_or(Fault::InvalidState)? == self.unit)
    }
}

enum Difference {
    First,
    Last,
}

enum Comparison {
    Unit,
    Chunk,
}

struct Key<I> {
    hash: u32,
    length: usize,
    units: I,
    comparison: Comparison,
}

impl<I: Iterator<Item = u16> + Clone> Key<I> {
    /// Comparing the leaf gives either identity or a bit on which this
    /// path has never branched. With a fixed length, at most 16 bits per
    /// unit can separate a spelling from all previously inserted keys.
    async fn distinguish<E, F>(
        &self,
        text: &[u16],
        work: &mut impl Work<Error = F>,
        difference: Difference,
    ) -> Result<Option<Witness>, F>
    where
        F: From<Fault<E>>,
    {
        let mut units = self.units.clone();
        let mut at = 0u32;
        let width = match self.comparison {
            Comparison::Unit => 1,
            Comparison::Chunk => CHUNK,
        };
        let mut witness = None;
        for chunk in text.chunks(width) {
            work.charge(chunk.len()).await?;
            for &other in chunk {
                let unit = units.next().ok_or(Fault::InvalidState)?;
                let diff = unit ^ other;
                if diff != 0 {
                    witness = Some(Witness {
                        at,
                        unit,
                        mask: diff.isolate_lowest_one(),
                    });
                    if matches!(difference, Difference::First) {
                        return Ok(witness);
                    }
                }
                at = at.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        if units.next().is_some() {
            return Err(Fault::InvalidState.into());
        }
        Ok(witness)
    }

    fn side<E>(&self, index: &Trie, text: &[u16]) -> Result<Side, Fault<E>> {
        let same = match index.split {
            Split::Hash(mask) => (index.hash ^ self.hash) & mask == 0,
            Split::Length(mask) => {
                (text.len() ^ self.length) & usize::try_from(mask).map_err(|_| Fault::Overflow)?
                    == 0
            }
            Split::Unit(at, mask) => {
                let at = usize::try_from(at).map_err(|_| Fault::Overflow)?;
                let unit = self.units.clone().nth(at).ok_or(Fault::InvalidState)?;
                (unit ^ text.get(at).ok_or(Fault::InvalidState)?) & mask == 0
            }
            Split::Anchor | Split::Shared => return Err(Fault::InvalidState),
        };
        Ok(if same { Side::New } else { Side::Old })
    }

    fn walk<'a, E, F>(
        &self,
        last: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        work: &mut impl FnMut(usize) -> Result<(), F>,
        mut restore: Option<(usize, &mut Verification)>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
    {
        let verification = restore
            .as_mut()
            .map(|(_, verification)| &mut **verification);
        let place = immediate(pin!(self.radix(last, &read, work, verification)))?;
        // Keep the crowded-bucket future off the native stack during
        // ordinary synchronous lookups, even in unoptimized builds.
        place.map_or_else(|| immediate(pin!(self.trie(last, read, work, restore))), Ok)
    }

    async fn radix<'a, E, F>(
        &self,
        last: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        work: &mut impl Work<Error = F>,
        mut verification: Option<&mut Verification>,
    ) -> Result<Option<Placement>, F>
    where
        F: From<Fault<E>>,
    {
        let mut radix = Radix {
            hash: self.hash,
            links: [ABSENT; DEPTH + 1],
        };
        let mut shared = 0;
        let mut count = 0usize;
        let mut cursor = last.radix.map(Root::id);
        while let Some(id) = cursor {
            work.charge(1).await?;
            let SearchRow::String(older, text) = read(id) else {
                return Err(Fault::InvalidState.into());
            };
            let Route::Radix(previous) = &older.0 else {
                return Err(Fault::InvalidState.into());
            };
            if radix.first() != previous.first() {
                if Some(id) != last.radix.map(Root::id) || previous.first() != last.first {
                    return Err(Fault::InvalidState.into());
                }
                cursor = last.opposite.map(Root::id);
                if cursor.is_some_and(|next| next.index() >= id.index()) {
                    return Err(Fault::InvalidState.into());
                }
                continue;
            }
            if self.hash == previous.hash
                && self.length == text.len()
                && verification
                    .as_mut()
                    .is_none_or(|verification| verification.reserve_comparison(self.length))
                && pin!(self.distinguish(text, work, Difference::First))
                    .await?
                    .is_none()
            {
                return Ok(Some(Placement::Existing(id)));
            }
            cursor = radix.inherit(id, previous, &mut shared)?;
            if radix.links.last().is_some_and(|&link| link != ABSENT) {
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        // Preserve the compact, immutable common path. A bucket never
        // exceeds RADIX_LIMIT: additional keys enter the digital trie.
        Ok((count < RADIX_LIMIT).then_some(Placement::Vacant(Vacancy(Index(Route::Radix(radix))))))
    }

    async fn trie<'a, E, F>(
        &self,
        last: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
        work: &mut impl Work<Error = F>,
        mut restore: Option<(usize, &mut Verification)>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
    {
        let read = |id| match read(id) {
            SearchRow::Invalid => Err(Fault::<E>::InvalidState),
            SearchRow::String(Index(Route::Trie(trie)), units) => Ok(Some((trie, units))),
            SearchRow::Missing | SearchRow::String(Index(Route::Radix(_)), _) => Ok(None),
        };
        let credit = last.credit;
        let head = last.trie;
        let last = head.map(Root::id);
        let mut index = Trie {
            hash: self.hash,
            anchor: None,
            parent: None,
            children: [None; 3],
            split: Split::Anchor,
            backup: None,
        };
        let Some(last) = last else {
            return Ok(Placement::Vacant(Vacancy(Index(Route::Trie(index)))));
        };
        work.charge(1).await?;
        let (recent, _) = read(last)?.ok_or(Fault::InvalidState)?;
        let anchor = recent.anchor.unwrap_or(last);
        index.anchor = Some(anchor);
        index.backup = if recent.needs_ranks() {
            head
        } else {
            recent.backup
        };
        let mut leaf = anchor;
        let mut edge = Edge {
            node: anchor,
            side: Side::Old,
        };
        let mut spelling = false;
        loop {
            let (parent, _) = read(edge.node)?.ok_or(Fault::InvalidState)?;
            if let Some(next) = parent.child(edge.side)
                && let Some((branch, units)) = read(next)?
                && branch.parent == Some(edge)
            {
                if next.index() <= edge.node.index() {
                    return Err(Fault::InvalidState.into());
                }
                work.charge(1).await?;
                let side = self.side(branch, units)?;
                if side == Side::New {
                    leaf = next;
                }
                edge = Edge { node: next, side };
                continue;
            }
            let (candidate, units) = read(leaf)?.ok_or(Fault::InvalidState)?;
            let diff = candidate.hash ^ self.hash;
            index.split = if diff != 0 {
                Split::Hash(diff.isolate_lowest_one())
            } else if self.length != units.len() {
                let diff = u32::try_from(self.length ^ units.len()).map_err(|_| Fault::Overflow)?;
                Split::Length(diff.isolate_lowest_one())
            } else if !spelling {
                // Partition by the complete fingerprint and length before
                // consulting any unit. Short lookups never enter long keys.
                if let Some((growth, verification)) = &mut restore
                    && self.length.saturating_sub(CHUNK) > credit.saturating_add(*growth)
                {
                    verification.needs_ranks = true;
                    index.split = Split::Shared;
                    return Ok(Placement::Vacant(Vacancy(Index(Route::Trie(index)))));
                }
                spelling = true;
                edge = Edge {
                    node: leaf,
                    side: Side::Spelling,
                };
                continue;
            } else {
                let miss = pin!(self.distinguish(units, work, Difference::First)).await?;
                let Some(first) = miss else {
                    return Ok(Placement::Existing(leaf));
                };
                if restore.is_none() && self.length > CHUNK {
                    let mut other = index.backup.map(Root::id);
                    let mut last = None;
                    while let Some(id) = other {
                        work.charge(1).await?;
                        let (shared, text) = read(id)?.ok_or(Fault::InvalidState)?;
                        other = shared.backup.map(Root::id);
                        if other.is_some_and(|previous| previous.index() >= id.index()) {
                            return Err(Fault::InvalidState.into());
                        }
                        if self.length != text.len()
                            || self.hash != shared.hash
                            || !first.agrees(text)?
                        {
                            continue;
                        }
                        // The difference may move in either direction across
                        // overlapping views. Find its other endpoint once.
                        let end = if let Some(end) = last {
                            end
                        } else {
                            let end = pin!(self.distinguish(units, work, Difference::Last))
                                .await?
                                .ok_or(Fault::InvalidState)?;
                            last = Some(end);
                            end
                        };
                        if end.agrees(text)?
                            && pin!(self.distinguish(text, work, Difference::First))
                                .await?
                                .is_none()
                        {
                            return Ok(Placement::Existing(id));
                        }
                    }
                }
                Split::Unit(first.at, first.mask)
            };
            index.parent = Some(edge);
            return Ok(Placement::Vacant(Vacancy(Index(Route::Trie(index)))));
        }
    }
}

/// A child left by rollback may be absent or reused. A malformed
/// committed row cannot serve as evidence that a spelling is vacant.
pub enum SearchRow<'a> {
    Missing,
    Invalid,
    String(&'a Index, &'a [u16]),
}

pub enum Placement {
    Existing(StringId),
    Vacant(Vacancy),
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
        root: Roots,
        read: impl Fn(StringId) -> SearchRow<'a>,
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
        let key = Key {
            hash: self.hash,
            length: tail.len(),
            units: tail.iter().copied(),
            comparison: Comparison::Chunk,
        };
        key.walk(root, read, &mut work, None)
    }
}

fn extend_hash(hash: u32, unit: u16) -> u32 {
    hash.wrapping_add(u32::from(unit)).wrapping_mul(FACTOR)
}

// Only synchronous debit and snapshot callbacks reach this adapter.
fn immediate<T, E, F>(task: Pin<&mut impl Future<Output = Result<T, F>>>) -> Result<T, F>
where
    F: From<Fault<E>>,
{
    match task.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(Fault::InvalidState.into()),
    }
}

/// `ExactSizeIterator` is a safe host trait. Its default `len` can panic on
/// inconsistent hints. The consumer must still check the actual count.
pub fn declared_units<E>(units: &impl ExactSizeIterator) -> Result<usize, Fault<E>> {
    let (len, upper) = units.size_hint();
    if upper != Some(len) {
        return Err(Fault::InvalidState);
    }
    Ok(len)
}
