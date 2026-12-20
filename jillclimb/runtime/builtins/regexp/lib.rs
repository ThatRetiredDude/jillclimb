//! Parse ECMAScript regular expressions into immutable, non-recursive patterns.

#![no_std]

use core::future::Future;
use core::num::NonZeroUsize;

use jillclimb_character::{is_identifier_part, is_identifier_start};
use jillclimb_regexp_properties::{MAX_EXPRESSION_LEN, MAX_SEQUENCE_UNITS, Property};
use jillclimb_regexp_text::{CaptureScan, Captures, Context, Cursor, Escape, Quantifier};

pub use jillclimb_regexp_text::{CaptureNumber, Error, Flags, Syntax};

// Keep the representation private and issue each ID with its corresponding
// entry. IDs distinguish kinds, but an ID may still come from another arena.
macro_rules! arena_id {
    ($vis:vis $id:ident, $emit:ident, $entry:ident, $ty:ty) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        $vis struct $id(NonZeroUsize);

        impl $id {
            const fn index(self) -> usize {
                self.0.get().saturating_sub(1)
            }
        }

        impl<E, F: Tick<Error = E>> Parser<'_, '_, F> {
            fn $emit(&mut self, value: $ty) -> Result<$id, Error<E>> {
                self.emit(Entry::$entry(value)).map($id)
            }
        }
    };
}

/// Charge synchronous scans within a term.
pub trait Tick {
    type Error;

    fn tick(&mut self) -> Result<(), Self::Error>;

    /// A name index probe replaces a different scan in older bytecode.
    fn probe(&mut self) -> Result<(), Self::Error> {
        self.tick()
    }
}

/// A running interpreter must explicitly provide a suspension point
/// between terms, capture-count units and name steps.
pub trait Work: Tick + Send {
    fn step(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

impl<E, F: FnMut() -> Result<(), E>> Tick for F {
    type Error = E;

    fn tick(&mut self) -> Result<(), E> {
        self()
    }
}

/// Stored only on the immutable spelling that was parsed. Each Unicode
/// mode has one bit per combination of the i/m/s modifiers.
#[derive(Clone, Copy, Debug, Default)]
pub struct ValidatedSyntax {
    legacy: u8,
    unicode: u8,
    sets: u8,
}

impl ValidatedSyntax {
    /// Parse all flags before looking in this cache. d/g/y only affect
    /// execution and results but malformed or repeated flags must fail.
    pub fn missing<'a>(&'a mut self, source: &'a [u16], flags: Flags) -> Option<PendingSyntax<'a>> {
        let word = if flags.unicode_sets() {
            &mut self.sets
        } else if flags.unicode() {
            &mut self.unicode
        } else {
            &mut self.legacy
        };
        let modifiers = u32::from(flags.ignore_case())
            | (u32::from(flags.multiline()) << 1)
            | (u32::from(flags.dot_all()) << 2);
        let bit = 1u8.rotate_left(modifiers);
        if *word & bit != 0 {
            return None;
        }
        Some(PendingSyntax {
            source,
            flags,
            next: Some((word, bit)),
        })
    }
}

/// The spelling and the cache slot remain borrowed through parsing.
#[must_use]
pub struct PendingSyntax<'a> {
    source: &'a [u16],
    flags: Flags,
    next: Option<(&'a mut u8, u8)>,
}

impl<'a> PendingSyntax<'a> {
    pub const fn uncached(source: &'a [u16], flags: Flags) -> Self {
        Self {
            source,
            flags,
            next: None,
        }
    }

    pub const fn source(&self) -> &[u16] {
        self.source
    }

    pub const fn flags(&self) -> Flags {
        self.flags
    }

    pub fn parse<E>(
        self,
        slots: &mut [Slot],
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<CheckedSyntax<'a>, Error<E>> {
        parse(self.source, self.flags, slots, step)?;
        Ok(CheckedSyntax(self.next))
    }
}

/// After cleanup the check can only be published to its original slot.
#[must_use]
pub struct CheckedSyntax<'a>(Option<(&'a mut u8, u8)>);

impl CheckedSyntax<'_> {
    pub const fn publish(self) {
        if let Some((word, bit)) = self.0 {
            *word |= bit;
        }
    }
}

/// Child references point into the same arena. The parser always emits
/// children before parents and never retains a reference to the source.
#[derive(Clone, Copy, Debug)]
pub struct Pattern<'n> {
    slots: &'n [Slot],
    flags: Flags,
    root: NodeId,
    captures: u32,
}

impl<'n> Pattern<'n> {
    pub const fn flags(self) -> Flags {
        self.flags
    }

    pub const fn root(self) -> NodeId {
        self.root
    }

    pub const fn captures(self) -> u32 {
        self.captures
    }

    pub fn node(self, id: NodeId) -> Option<Node> {
        match self.slots.get(id.index())?.0 {
            Entry::Node(node) => Some(node),
            Entry::Repeat(_) => Some(Node::Repeat(RepeatId(id.0))),
            Entry::Unnamed
            | Entry::Named { .. }
            | Entry::Prefix(_)
            | Entry::Lookup(_)
            | Entry::Link(_)
            | Entry::Set(_)
            | Entry::Letter(_)
            | Entry::String(_)
            | Entry::Name(_)
            | Entry::Branch(_)
            | Entry::Class(_) => None,
        }
    }

    pub fn repeat(self, id: RepeatId) -> Option<&'n Repeat> {
        let Entry::Repeat(repeat) = &self.slots.get(id.index())?.0 else {
            return None;
        };
        Some(repeat)
    }

    pub fn set(self, id: SetId) -> Option<Set> {
        Some(self.set_info(id)?.set)
    }

    pub fn max_units(self, id: SetId) -> Option<usize> {
        Some(self.set_info(id)?.max_units)
    }

    pub fn may_contain_strings(self, id: SetId) -> bool {
        self.set_info(id).is_some_and(|info| info.strings)
    }

    fn set_info(self, id: SetId) -> Option<SetInfo> {
        let Entry::Set(info) = self.slots.get(id.index())?.0 else {
            return None;
        };
        Some(info)
    }

    /// One-based capture numbers. Equal decoded names have the same ID.
    pub fn name(self, capture: u32) -> Option<NameId> {
        if capture > self.captures {
            return None;
        }
        let Entry::Named { name, .. } = self.slots.get(CaptureNumber::new(capture)?.index()?)?.0
        else {
            return None;
        };
        Some(name)
    }

    /// Decoded code points of a group name.
    pub fn letters(self, id: NameId) -> Option<&'n [Slot]> {
        let end = id.index();
        let Entry::Name(Name { start, .. }) = self.slots.get(end)?.0 else {
            return None;
        };
        self.slots.get(start..end)
    }

    /// Decoded code points of a class string.
    pub fn string(self, id: StringId) -> Option<&'n [Slot]> {
        let end = id.index();
        let Entry::String(start) = self.slots.get(end)?.0 else {
            return None;
        };
        self.slots.get(start..end)
    }
}

arena_id!(pub NodeId, node, Node, Node);
arena_id!(pub RepeatId, emit_repeat, Repeat, Repeat);
arena_id!(pub SetId, emit_set, Set, SetInfo);
arena_id!(pub NameId, emit_name, Name, Name);
arena_id!(pub StringId, emit_string, String, usize);
arena_id!(LetterId, emit_letter, Letter, Letter);

/// Local flags include all enclosing modifier groups.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Node {
    Empty,
    Sequence(NodeId, NodeId),
    Choice(NodeId, NodeId),
    Literal(u32, Flags),
    Dot(Flags),
    Class(SetId, Flags),
    Start(Flags),
    End(Flags),
    Boundary {
        negative: bool,
        flags: Flags,
    },
    Look {
        body: NodeId,
        negative: bool,
        behind: bool,
    },
    Repeat(RepeatId),
    Capture(CaptureNumber, NodeId),
    Backref(CaptureNumber, Flags),
    NamedBackref(NameId, Flags),
}

/// Each iteration clears captures in the half-open range first..end.
/// Repetition metadata occupies the node's own slot. Only repetition
/// nodes expose a handle that can be saved for another iteration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Repeat {
    pub body: NodeId,
    pub min: u64,
    pub max: Option<u64>,
    pub lazy: bool,
    pub first: CaptureNumber,
    pub end: CaptureNumber,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Set {
    Empty,
    Range(u32, u32),
    Digit,
    Space,
    Word,
    /// A negative property escape complements *before* case folding in u mode.
    Property(Property, bool),
    String(StringId),
    Union(SetId, SetId),
    Intersection(SetId, SetId),
    Difference(SetId, SetId),
    Not(SetId),
}

/// Host-provided storage. No slot can hold a pointer to another allocation.
#[derive(Clone, Copy, Debug, Default)]
pub struct Slot(Entry);

impl Slot {
    pub const fn letter(&self) -> Option<u32> {
        if let Entry::Letter(letter) = self.0 {
            Some(letter.point)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum Entry {
    #[default]
    Unnamed,
    Named {
        name: NameId,
        previous: Option<CaptureNumber>,
        depth: usize,
        nesting: usize,
        end: usize,
    },
    Prefix(Prefix),
    Lookup(Lookup),
    Link(LookupId),
    Node(Node),
    Repeat(Repeat),
    Set(SetInfo),
    Letter(Letter),
    String(usize),
    Name(Name),
    Branch(Branch),
    Class(Class),
}

#[derive(Clone, Copy, Debug, Default)]
struct Letter {
    point: u32,
    siblings: [Option<LetterId>; 2],
    next: Option<LetterId>,
    name: Option<NameId>,
}

#[derive(Clone, Copy, Debug)]
struct Name {
    start: usize,
    last_capture: Option<CaptureNumber>,
    first_cost: Option<usize>,
}

/// Literal parse charges across the program. v22 had two writers: the
/// earlier one checked every same-name pair, the later one only neighbors.
#[derive(Clone, Copy, Debug)]
pub struct LegacyWork {
    saved: usize,
    pub current: usize,
    pub late: Option<usize>,
    pub early: Option<usize>,
}

impl LegacyWork {
    pub const fn new(saved: usize) -> Self {
        Self {
            saved,
            current: 0,
            late: Some(0),
            early: Some(0),
        }
    }
}

struct Meter<'a, F> {
    spend: F,
    current: &'a mut Option<usize>,
    probes: &'a mut Option<usize>,
}

impl<E, F: FnMut(usize) -> Result<(), E>> Tick for Meter<'_, F> {
    type Error = E;

    fn tick(&mut self) -> Result<(), E> {
        *self.current = self.current.and_then(|n| n.checked_add(1));
        (self.spend)(1)
    }

    fn probe(&mut self) -> Result<(), E> {
        *self.probes = self.probes.and_then(|n| n.checked_add(1));
        self.tick()
    }
}

/// Old writers searched distinct names newest first. Each candidate
/// cost one tick, then one per compared letter for equal-length names.
/// Count candidates by (length, prefix) instead of repeating that scan.
/// The spelling slots are free to reuse once verification has parsed
/// the complete pattern. One node per letter suffices: the last letter
/// is compared when all the *preceding* letters match.
#[derive(Clone, Copy, Debug)]
struct LookupId(NonZeroUsize);

impl LookupId {
    const fn index(self) -> usize {
        self.0.get().saturating_sub(1)
    }
}

#[derive(Clone, Copy, Debug)]
struct Lookup {
    key: usize,
    count: usize,
    siblings: [Option<LookupId>; 2],
    next: Option<LookupId>,
}

impl Lookup {
    fn get<E>(slots: &mut [Slot], index: usize) -> Result<&mut Self, Error<E>> {
        let Some(Slot(Entry::Lookup(node))) = slots.get_mut(index) else {
            return Err(Error::InvalidState);
        };
        Ok(node)
    }

    fn insert<E>(
        slots: &mut [Slot],
        root: &mut Option<LookupId>,
        parent: Option<LookupId>,
        index: usize,
        key: usize,
    ) -> Result<LookupId, Error<E>> {
        let id = LookupId(
            NonZeroUsize::new(index.checked_add(1).ok_or(Error::Overflow)?)
                .ok_or(Error::InvalidState)?,
        );
        *slots.get_mut(index).ok_or(Error::InvalidState)? = Slot(Entry::Lookup(Self {
            key,
            count: 0,
            siblings: [None; 2],
            next: None,
        }));
        let first = if let Some(parent) = parent {
            &mut Self::get(slots, parent.index())?.next
        } else {
            root
        };
        let Some(mut at) = *first else {
            *first = Some(id);
            return Ok(id);
        };
        // As in Parser::extend, every edge consumes a bit of the key.
        let mut bits = key;
        for _ in 0..=usize::BITS {
            let node = Self::get(slots, at.index())?;
            if node.key == key {
                *slots.get_mut(index).ok_or(Error::InvalidState)? = Slot(Entry::Link(at));
                return Ok(at);
            }
            let edge = node.siblings.get_mut(bits & 1).ok_or(Error::InvalidState)?;
            let Some(next) = *edge else {
                *edge = Some(id);
                return Ok(id);
            };
            at = next;
            bits >>= 1;
        }
        Err(Error::InvalidState)
    }
}

#[derive(Default)]
struct Lookups {
    root: Option<LookupId>,
    distinct: usize,
    references: usize,
    work: Option<usize>,
}

impl Lookups {
    fn visit<E>(
        &mut self,
        slots: &mut [Slot],
        name: NameId,
        poll: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<(), Error<E>> {
        let Entry::Name(mut spelling) = slots.get(name.index()).ok_or(Error::InvalidState)?.0
        else {
            return Err(Error::InvalidState);
        };
        let mut cost = self.distinct;
        let mut key = name
            .index()
            .checked_sub(spelling.start)
            .ok_or(Error::InvalidState)?;
        let mut parent = None;
        for index in spelling.start..name.index() {
            poll().map_err(Error::Work)?;
            let slot = slots.get(index).ok_or(Error::InvalidState)?;
            if spelling.first_cost.is_none() {
                let point = slot.letter().ok_or(Error::InvalidState)?;
                let id = Lookup::insert(slots, &mut self.root, parent, index, key)?;
                let node = Lookup::get(slots, id.index())?;
                cost = cost.checked_add(node.count).ok_or(Error::Overflow)?;
                node.count = node.count.checked_add(1).ok_or(Error::Overflow)?;
                parent = Some(id);
                key = usize::try_from(point).map_err(|_| Error::Overflow)?;
            } else {
                let target = if let Entry::Link(id) = slot.0 {
                    id.index()
                } else {
                    index
                };
                let count = Lookup::get(slots, target)?.count;
                cost = cost.checked_add(count).ok_or(Error::Overflow)?;
            }
        }
        if let Some(first) = spelling.first_cost {
            // A repeated lookup stops at its own first occurrence, so
            // exclude exactly the candidates seen before it was inserted.
            cost = cost.checked_sub(first).ok_or(Error::InvalidState)?;
        } else {
            spelling.first_cost = Some(cost);
            *slots.get_mut(name.index()).ok_or(Error::InvalidState)? = Slot(Entry::Name(spelling));
            self.distinct = self.distinct.checked_add(1).ok_or(Error::Overflow)?;
        }
        // One lookup visits at most one tick per distinct name and its
        // letters (all in slots). Their quadratic sum need not fit the
        // host even when a current writer's work does.
        self.work = self.work.and_then(|sum| sum.checked_add(cost));
        Ok(())
    }

    fn account<E>(
        slots: &mut [Slot],
        captures: u32,
        base: usize,
        mut poll: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, Error<E>> {
        let count = usize::try_from(captures).map_err(|_| Error::Overflow)?;
        let mut names = Self {
            work: Some(0),
            ..Self::default()
        };
        // Merge captures (numbered at group open) with backreferences
        // (emitted in source order), including forward references.
        let mut cursor = count;
        for index in 0..=count {
            poll().map_err(Error::Work)?;
            let (end, definition) = if index == count {
                (slots.len(), None)
            } else if let Entry::Named { name, end, .. } =
                slots.get(index).ok_or(Error::InvalidState)?.0
            {
                (end, Some(name))
            } else {
                continue;
            };
            for i in cursor..end {
                poll().map_err(Error::Work)?;
                if let Entry::Node(Node::NamedBackref(id, _)) =
                    slots.get(i).ok_or(Error::InvalidState)?.0
                {
                    names.references = names.references.checked_add(1).ok_or(Error::Overflow)?;
                    names.visit(slots, id, &mut poll)?;
                }
            }
            cursor = end;
            if let Some(id) = definition {
                names.visit(slots, id, &mut poll)?;
            }
        }
        // First letter and closing '>' now each cost a step. Duplicate
        // definitions also lost two steps (start check and first frame),
        // and the final one-step-per-distinct-name pass disappeared.
        let references = names.references.checked_mul(2).ok_or(Error::Overflow)?;
        let common = base
            .checked_sub(names.distinct)
            .and_then(|n| n.checked_sub(references))
            .ok_or(Error::InvalidState)?;
        Ok(names.work.and_then(|n| n.checked_add(common)))
    }
}

/// Older bytecode writers charged one check against *every* prior capture
/// of a name. Reconstruct that count without replaying the quadratic scan.
/// A capture slot becomes a stack node only after parsing has finished.
#[derive(Clone, Copy, Debug, Default)]
struct Prefix {
    depth: usize,
    outer: Option<CaptureNumber>,
    earlier: usize,
    excess: usize,
}

impl Prefix {
    fn read(slots: &[Slot], number: Option<CaptureNumber>) -> Option<Self> {
        let Entry::Prefix(prefix) = slots.get(number?.index()?)?.0 else {
            return None;
        };
        Some(prefix)
    }

    fn account<E>(
        slots: &mut [Slot],
        captures: u32,
        mut remaining: usize,
        mut poll: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, Error<E>> {
        let count = usize::try_from(captures).map_err(|_| Error::Overflow)?;
        for index in 0..count {
            poll().map_err(Error::Work)?;
            let Entry::Named {
                previous,
                depth,
                nesting,
                ..
            } = slots.get(index).ok_or(Error::InvalidState)?.0
            else {
                continue;
            };
            let prefix = if previous.is_none() {
                Self::default()
            } else {
                let last = Self::read(slots, previous).ok_or(Error::InvalidState)?;
                // The disjunction separating two captures is the shallowest
                // one between adjacent occurrences. Keep strictly increasing
                // depths per name: each slot is pushed and popped at most once.
                let mut outer = previous;
                let mut retained = last;
                while retained.depth >= depth {
                    poll().map_err(Error::Work)?;
                    outer = retained.outer;
                    retained = Self::read(slots, outer).ok_or(Error::InvalidState)?;
                }
                // Each older check costs one tick plus the stack walk to
                // the disjunction. The latest check is already included.
                // Only the retained prefix has to walk past this depth.
                let distance = depth
                    .checked_sub(retained.depth)
                    .ok_or(Error::InvalidState)?;
                let cost = nesting.checked_sub(depth).ok_or(Error::InvalidState)?;
                let Some((excess, left)) = retained.deduct(distance, cost, last.earlier, remaining)
                else {
                    // These checks alone rule out the early writer.
                    // A later writer may still match the saved cost.
                    return Ok(None);
                };
                remaining = left;
                Self {
                    depth,
                    outer,
                    earlier: last.earlier.checked_add(1).ok_or(Error::Overflow)?,
                    excess,
                }
            };
            *slots.get_mut(index).ok_or(Error::InvalidState)? = Slot(Entry::Prefix(prefix));
        }
        Ok(Some(remaining))
    }

    fn deduct(
        self,
        distance: usize,
        cost: usize,
        earlier: usize,
        remaining: usize,
    ) -> Option<(usize, usize)> {
        let excess = distance
            .checked_mul(self.earlier)?
            .checked_add(self.excess)?;
        let checks = cost
            .checked_add(2)?
            .checked_mul(earlier)?
            .checked_add(excess)?;
        Some((excess, remaining.checked_sub(checks)?))
    }
}

#[derive(Clone, Copy, Debug)]
struct Branch {
    kind: Group,
    flags: Flags,
    first: CaptureNumber,
    cut: CaptureNumber,
    sequence: Option<NodeId>,
    choice: Option<NodeId>,
}

impl Branch {
    const fn new(kind: Group, flags: Flags, next: CaptureNumber) -> Self {
        Self {
            kind,
            flags,
            first: next,
            cut: next,
            sequence: None,
            choice: None,
        }
    }

    /// Captures in completed alternatives cannot participate together
    /// with a capture in the current alternative.
    fn disjoint(self, previous: CaptureNumber) -> bool {
        self.first <= previous && previous < self.cut
    }
}

#[derive(Clone, Copy, Debug)]
enum Group {
    Plain,
    Capture(CaptureNumber),
    Look { negative: bool, behind: bool },
}

#[derive(Clone, Copy, Debug)]
struct Class {
    negative: bool,
    result: Option<SetId>,
    operator: Option<Join>,
}

impl Class {
    const fn new(negative: bool) -> Self {
        Self {
            negative,
            result: None,
            operator: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SetInfo {
    set: Set,
    strings: bool,
    max_units: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Join {
    Union,
    Intersection,
    Difference,
}

#[derive(Clone, Copy)]
enum Operand {
    Point(u32),
    Set(SetId),
}

enum Role {
    Definition,
    Reference,
}

struct Reading {
    role: Role,
    start: usize,
    prefix: Option<LetterId>,
    digits: Option<u32>,
}

enum Pending {
    Name(Reading),
    Check { id: NameId, frame: usize },
}

// Captures then pattern nodes grow from the front. Open groups and
// nested classes grow from the back. Neither end can overwrite the other.
struct Parser<'p, 'n, F> {
    cursor: Cursor<'p>,
    slots: &'n mut [Slot],
    used: usize,
    stack: usize,
    names: Option<LetterId>,
    unresolved: usize,
    pending: Option<Pending>,
    captures: Captures,
    next: CaptureNumber,
    work: F,
}

impl<'p, 'n, E, F: Tick<Error = E>> Parser<'p, 'n, F> {
    fn new(
        cursor: Cursor<'p>,
        flags: Flags,
        slots: &'n mut [Slot],
        mut work: F,
    ) -> Result<Self, Error<E>> {
        let captures = cursor.clone().captures(flags, &mut || work.tick())?;
        let used = usize::try_from(captures.count).map_err(|_| Error::Overflow)?;
        for slot in slots.get_mut(..used).ok_or(Error::Capacity)? {
            work.tick().map_err(Error::Work)?;
            *slot = Slot::default();
        }
        Ok(Self::counted(cursor, slots, work, captures, used))
    }

    const fn counted(
        cursor: Cursor<'p>,
        slots: &'n mut [Slot],
        work: F,
        captures: Captures,
        used: usize,
    ) -> Self {
        let stack = slots.len();
        Self {
            cursor,
            slots,
            used,
            stack,
            names: None,
            unresolved: 0,
            pending: None,
            captures,
            next: CaptureNumber::FIRST,
            work,
        }
    }

    fn tick(&mut self) -> Result<(), Error<E>> {
        self.work.tick().map_err(Error::Work)
    }

    fn emit(&mut self, entry: Entry) -> Result<NonZeroUsize, Error<E>> {
        if self.used >= self.stack {
            return Err(Error::Capacity);
        }
        *self.slots.get_mut(self.used).ok_or(Error::Capacity)? = Slot(entry);
        self.used = self.used.checked_add(1).ok_or(Error::Overflow)?;
        NonZeroUsize::new(self.used).ok_or(Error::InvalidState)
    }

    fn push(&mut self, entry: Entry) -> Result<(), Error<E>> {
        if self.used >= self.stack {
            return Err(Error::Capacity);
        }
        self.stack = self.stack.checked_sub(1).ok_or(Error::Capacity)?;
        *self.slots.get_mut(self.stack).ok_or(Error::Capacity)? = Slot(entry);
        Ok(())
    }

    fn pop(&mut self) -> Result<Entry, Error<E>> {
        let entry = self
            .slots
            .get(self.stack)
            .ok_or(Error::Syntax(Syntax::UnmatchedParenthesis))?
            .0;
        self.stack = self.stack.checked_add(1).ok_or(Error::Overflow)?;
        Ok(entry)
    }

    fn parse(mut self, flags: Flags) -> Result<Pattern<'n>, Error<E>> {
        let mut branch = Branch::new(Group::Plain, flags, self.next);
        loop {
            self.tick()?;
            if self.cursor.done() && self.pending.is_none() {
                return self.finish(branch, flags);
            }
            branch = self.term(branch)?;
        }
    }

    fn finish(mut self, branch: Branch, flags: Flags) -> Result<Pattern<'n>, Error<E>> {
        if self.stack != self.slots.len() {
            return Err(Error::Syntax(Syntax::UnclosedGroup));
        }
        let root = self.finish_branch(branch)?;
        self.check_references()?;
        Ok(Pattern {
            slots: self.slots.get(..self.used).ok_or(Error::InvalidState)?,
            root,
            flags,
            captures: self.captures.count,
        })
    }

    fn term(&mut self, mut branch: Branch) -> Result<Branch, Error<E>> {
        if let Some(pending) = self.pending.take() {
            return self.resume_name(branch, pending);
        }
        if self.cursor.eat(b'|') {
            branch.choice = Some(self.finish_branch(branch)?);
            branch.sequence = None;
            branch.cut = self.next;
        } else if self.cursor.eat(b'(') {
            self.push(Entry::Branch(branch))?;
            branch = self.open_group(branch)?;
        } else if self.cursor.eat(b')') {
            let Entry::Branch(mut parent) = self.pop()? else {
                return Err(Error::InvalidState);
            };
            self.close_group(&mut parent, branch)?;
            branch = parent;
        } else if let Some(node) = self.atom(branch.flags)? {
            let can_repeat = !matches!(node, Node::Start(_) | Node::End(_) | Node::Boundary { .. });
            let id = self.node(node)?;
            self.append(&mut branch, id, self.next, can_repeat)?;
        }
        Ok(branch)
    }

    fn finish_branch(&mut self, branch: Branch) -> Result<NodeId, Error<E>> {
        let right = if let Some(id) = branch.sequence {
            id
        } else {
            self.node(Node::Empty)?
        };
        if let Some(left) = branch.choice {
            self.node(Node::Choice(left, right))
        } else {
            Ok(right)
        }
    }

    // A complete quantifier requires a repeatable term, even if its
    // bounds are reversed. Keep the work needed to read both bounds.
    fn quantifier(&mut self, can_repeat: bool) -> Result<Option<Quantifier>, Error<E>> {
        let parsed = self.cursor.quantifier(&mut || self.work.tick());
        if !can_repeat && matches!(parsed, Ok(Some(_)) | Err(Error::Syntax(Syntax::Quantifier))) {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        parsed
    }

    fn append(
        &mut self,
        branch: &mut Branch,
        mut id: NodeId,
        first: CaptureNumber,
        can_repeat: bool,
    ) -> Result<(), Error<E>> {
        let quantifier = self.quantifier(can_repeat)?;
        if let Some(q) = quantifier {
            let repeat = self.emit_repeat(Repeat {
                body: id,
                min: q.min,
                max: q.max,
                lazy: q.lazy,
                first,
                end: self.next,
            })?;
            id = NodeId(repeat.0);
        }
        if let Some(left) = branch.sequence {
            id = self.node(Node::Sequence(left, id))?;
        }
        branch.sequence = Some(id);
        // An unconsumed brace after a term is a malformed suffix in Unicode
        // mode. After a complete quantifier it starts a new term instead.
        if quantifier.is_none() && branch.flags.full_unicode() && self.cursor.ascii() == Some(b'{')
        {
            // Charge the term at the brace before reporting the failure.
            self.tick()?;
            return Err(Error::Syntax(Syntax::Quantifier));
        }
        Ok(())
    }

    fn open_group(&mut self, parent: Branch) -> Result<Branch, Error<E>> {
        let mut flags = parent.flags;
        let kind = if self.cursor.eat(b'?') {
            let behind = self.cursor.eat(b'<');
            if self.cursor.eat(b'=') {
                Group::Look {
                    negative: false,
                    behind,
                }
            } else if self.cursor.eat(b'!') {
                Group::Look {
                    negative: true,
                    behind,
                }
            } else if behind {
                self.begin_name(Role::Definition);
                return Ok(parent);
            } else {
                flags = self
                    .cursor
                    .modifiers(flags)
                    .ok_or(Error::Syntax(Syntax::Pattern))?;
                Group::Plain
            }
        } else {
            Group::Capture(self.next)
        };
        self.group(kind, flags)
    }

    fn group(&mut self, kind: Group, flags: Flags) -> Result<Branch, Error<E>> {
        if matches!(kind, Group::Capture(_)) {
            if self.next.get() > self.captures.count {
                return Err(Error::InvalidState);
            }
            self.next = self.next.next().ok_or(Error::Overflow)?;
        }
        Ok(Branch::new(kind, flags, self.next))
    }

    fn close_group(&mut self, parent: &mut Branch, branch: Branch) -> Result<(), Error<E>> {
        let body = self.finish_branch(branch)?;
        let (id, first, can_repeat) = match branch.kind {
            Group::Plain => (body, branch.first, true),
            Group::Capture(n) => (self.node(Node::Capture(n, body))?, n, true),
            Group::Look { negative, behind } => (
                self.node(Node::Look {
                    body,
                    negative,
                    behind,
                })?,
                branch.first,
                !behind && !branch.flags.full_unicode(),
            ),
        };
        self.append(parent, id, first, can_repeat)
    }

    const fn begin_name(&mut self, role: Role) {
        self.pending = Some(Pending::Name(Reading {
            role,
            start: self.used,
            prefix: None,
            digits: None,
        }));
    }

    // Keep the parent branch until the complete name has been decoded
    // and any duplicate definition has passed MightBothParticipate.
    fn resume_name(&mut self, mut branch: Branch, pending: Pending) -> Result<Branch, Error<E>> {
        let (id, frame) = match pending {
            Pending::Name(mut reading) => {
                let Some(id) = self.name_step(&mut reading)? else {
                    self.pending = Some(Pending::Name(reading));
                    return Ok(branch);
                };
                if matches!(reading.role, Role::Reference) {
                    let node = self.node(Node::NamedBackref(id, branch.flags))?;
                    self.append(&mut branch, node, self.next, true)?;
                    return Ok(branch);
                }
                (id, self.stack)
            }
            Pending::Check { id, frame } => (id, frame),
        };
        let mut name = self.read_name(id)?;
        // Only the latest occurrence needs checking. For A, B, C in
        // source order, the disjunctions separating A/B and B/C both
        // enclose B. The outer one therefore also separates A and C.
        if let Some(previous) = name.last_capture {
            if frame == self.slots.len() {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            let Some(Slot(Entry::Branch(parent))) = self.slots.get(frame) else {
                return Err(Error::InvalidState);
            };
            if !parent.disjoint(previous) {
                self.pending = Some(Pending::Check {
                    id,
                    frame: frame.checked_add(1).ok_or(Error::Overflow)?,
                });
                return Ok(branch);
            }
        } else {
            self.unresolved = self.unresolved.checked_sub(1).ok_or(Error::InvalidState)?;
        }
        let index = self.next.index().ok_or(Error::InvalidState)?;
        *self.slots.get_mut(index).ok_or(Error::InvalidState)? = Slot(Entry::Named {
            name: id,
            previous: name.last_capture,
            depth: if name.last_capture.is_none() {
                0
            } else {
                self.slots
                    .len()
                    .checked_sub(frame)
                    .ok_or(Error::InvalidState)?
            },
            nesting: self
                .slots
                .len()
                .checked_sub(self.stack)
                .ok_or(Error::InvalidState)?,
            end: self.used,
        });
        name.last_capture = Some(self.next);
        *self.slots.get_mut(id.index()).ok_or(Error::InvalidState)? = Slot(Entry::Name(name));
        self.group(Group::Capture(self.next), branch.flags)
    }

    fn name_step(&mut self, reading: &mut Reading) -> Result<Option<NameId>, Error<E>> {
        if let Some(prefix) = reading.prefix
            && reading.digits.is_none()
            && self.cursor.eat(b'>')
        {
            if let Some(id) = self.letter(prefix)?.name {
                // A duplicate followed only existing edges, so its entire
                // scratch spelling can be discarded.
                self.used = reading.start;
                return Ok(Some(id));
            }
            let id = self.emit_name(Name {
                start: reading.start,
                last_capture: None,
                first_cost: None,
            })?;
            self.letter(prefix)?.name = Some(id);
            self.unresolved = self.unresolved.checked_add(1).ok_or(Error::Overflow)?;
            return Ok(Some(id));
        }
        let Some(ch) = self.cursor.name_step(&mut reading.digits)? else {
            return Ok(None);
        };
        let valid = if reading.prefix.is_none() {
            is_identifier_start(ch)
        } else {
            is_identifier_part(ch)
        };
        if !valid {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        reading.prefix = Some(self.extend(reading.prefix, u32::from(ch))?);
        Ok(None)
    }

    fn letter(&mut self, id: LetterId) -> Result<&mut Letter, Error<E>> {
        let Some(Slot(Entry::Letter(letter))) = self.slots.get_mut(id.index()) else {
            return Err(Error::InvalidState);
        };
        Ok(letter)
    }

    // Each distinct prefix is indexed by one of its decoded letters.
    // Sibling edges consume one scalar bit at a time: no hashes, no
    // unbounded collision chains and no extra pattern slots. Still emit
    // every letter so Pattern::letters returns a contiguous spelling.
    fn extend(&mut self, prefix: Option<LetterId>, point: u32) -> Result<LetterId, Error<E>> {
        let id = self.emit_letter(Letter {
            point,
            ..Letter::default()
        })?;
        let first = if let Some(parent) = prefix {
            &mut self.letter(parent)?.next
        } else {
            &mut self.names
        };
        let Some(mut at) = *first else {
            *first = Some(id);
            return Ok(id);
        };
        let mut bits = point;
        for _ in 0..=21 {
            self.work.probe().map_err(Error::Work)?;
            let letter = self.letter(at)?;
            if letter.point == point {
                return Ok(at);
            }
            let edge = letter
                .siblings
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Error::InvalidState)?;
            let Some(next) = *edge else {
                *edge = Some(id);
                return Ok(id);
            };
            at = next;
            bits >>= 1;
        }
        Err(Error::InvalidState)
    }

    fn read_name(&self, id: NameId) -> Result<Name, Error<E>> {
        if let Some(Slot(Entry::Name(name))) = self.slots.get(id.index()) {
            Ok(*name)
        } else {
            Err(Error::InvalidState)
        }
    }

    const fn check_references(&self) -> Result<(), Error<E>> {
        if self.next.get().saturating_sub(1) != self.captures.count {
            return Err(Error::InvalidState);
        }
        if self.unresolved != 0 {
            return Err(Error::Syntax(Syntax::Backreference));
        }
        Ok(())
    }

    fn atom(&mut self, flags: Flags) -> Result<Option<Node>, Error<E>> {
        match self.cursor.ascii() {
            Some(b'*' | b'+' | b'?') => return Err(Error::Syntax(Syntax::AtomCharacter)),
            Some(b']' | b'}' | b'{') if flags.full_unicode() => {
                return Err(Error::Syntax(Syntax::AtomCharacter));
            }
            // Annex B permits a literal brace, but forbids a complete
            // braced quantifier in term position.
            Some(b'{') => {
                self.quantifier(false)?;
            }
            _ => {}
        }
        if self.cursor.eat(b'^') {
            return Ok(Some(Node::Start(flags)));
        }
        if self.cursor.eat(b'$') {
            return Ok(Some(Node::End(flags)));
        }
        if self.cursor.eat(b'.') {
            return Ok(Some(Node::Dot(flags)));
        }
        if self.cursor.eat(b'[') {
            return Ok(Some(Node::Class(self.class(flags)?, flags)));
        }
        if self.cursor.eat(b'\\') {
            let escape = self.escape(flags, Context::Atom)?;
            return match escape {
                Escape::Point(point) => Ok(Some(Node::Literal(point, flags))),
                Escape::Boundary(negative) => Ok(Some(Node::Boundary { negative, flags })),
                Escape::Backref(n) => Ok(Some(Node::Backref(n, flags))),
                Escape::NamedBackref => {
                    self.begin_name(Role::Reference);
                    Ok(None)
                }
                Escape::Digit(_) | Escape::Word(_) | Escape::Space(_) | Escape::Property(_) => {
                    Ok(Some(Node::Class(self.set_escape(escape, flags)?, flags)))
                }
                Escape::Strings => Err(Error::InvalidState),
            };
        }
        let cp = self
            .cursor
            .point(flags.full_unicode())
            .ok_or(Error::Syntax(Syntax::Pattern))?;
        Ok(Some(Node::Literal(cp, flags)))
    }

    fn set_info(&self, id: SetId) -> Result<SetInfo, Error<E>> {
        if let Some(Slot(Entry::Set(info))) = self.slots.get(id.index()) {
            Ok(*info)
        } else {
            Err(Error::InvalidState)
        }
    }

    fn set(&mut self, set: Set) -> Result<SetId, Error<E>> {
        let (strings, max_units) = match set {
            Set::Empty | Set::Range(..) | Set::Digit | Set::Space | Set::Word => (false, 2),
            Set::Property(property, _) => {
                if property.may_contain_strings() {
                    (true, MAX_SEQUENCE_UNITS)
                } else {
                    (false, 2)
                }
            }
            Set::String(id) => {
                let Some(Slot(Entry::String(start))) = self.slots.get(id.index()) else {
                    return Err(Error::InvalidState);
                };
                let len = id.index().checked_sub(*start).ok_or(Error::InvalidState)?;
                (len != 1, len.checked_mul(2).ok_or(Error::Overflow)?)
            }
            Set::Union(l, r) => {
                let left = self.set_info(l)?;
                let right = self.set_info(r)?;
                (
                    left.strings || right.strings,
                    left.max_units.max(right.max_units),
                )
            }
            Set::Intersection(l, r) => {
                let left = self.set_info(l)?;
                let right = self.set_info(r)?;
                (
                    left.strings && right.strings,
                    left.max_units.min(right.max_units),
                )
            }
            Set::Difference(l, _) => {
                let left = self.set_info(l)?;
                (left.strings, left.max_units)
            }
            Set::Not(id) => {
                if self.set_info(id)?.strings {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
                (false, 2)
            }
        };
        self.emit_set(SetInfo {
            set,
            strings,
            max_units,
        })
    }

    fn escape(&mut self, flags: Flags, context: Context) -> Result<Escape, Error<E>> {
        self.cursor
            .escape(flags, context, self.captures, &mut || self.work.tick())
    }

    fn set_escape(&mut self, escape: Escape, flags: Flags) -> Result<SetId, Error<E>> {
        let (set, negative) = match escape {
            Escape::Digit(invert) => (Set::Digit, invert),
            Escape::Space(invert) => (Set::Space, invert),
            Escape::Word(invert) => (Set::Word, invert),
            Escape::Property(invert) => {
                let property = self.property().ok_or(Error::Syntax(Syntax::Pattern))?;
                if property.may_contain_strings() && (invert || !flags.unicode_sets()) {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
                (Set::Property(property, invert), false)
            }
            Escape::Point(_)
            | Escape::Boundary(_)
            | Escape::Backref(_)
            | Escape::NamedBackref
            | Escape::Strings => return Err(Error::InvalidState),
        };
        let id = self.set(set)?;
        if negative {
            self.set(Set::Not(id))
        } else {
            Ok(id)
        }
    }

    fn property(&mut self) -> Option<Property> {
        if !self.cursor.eat(b'{') {
            return None;
        }
        let mut name = [0; MAX_EXPRESSION_LEN];
        let mut len = 0usize;
        while !self.cursor.eat(b'}') {
            *name.get_mut(len)? = self.cursor.ascii()?;
            len = len.checked_add(1)?;
            self.cursor.advance();
        }
        Property::parse(core::str::from_utf8(name.get(..len)?).ok()?)
    }

    fn class(&mut self, flags: Flags) -> Result<SetId, Error<E>> {
        let base = self.stack;
        let mut class = Class::new(self.cursor.eat(b'^'));
        loop {
            self.tick()?;
            let operand = if self.cursor.eat(b']') {
                let id = self.close_class(class)?;
                if self.stack == base {
                    return Ok(id);
                }
                let Entry::Class(parent) = self.pop()? else {
                    return Err(Error::InvalidState);
                };
                class = parent;
                Operand::Set(id)
            } else if flags.unicode_sets() && self.cursor.eat(b'[') {
                self.push(Entry::Class(class))?;
                class = Class::new(self.cursor.eat(b'^'));
                continue;
            } else {
                self.operand(flags)?
            };
            let id = if self.range_dash(flags) {
                // A v-mode range is a ClassUnion only, never an operand
                // of an intersection or subtraction without nesting.
                if matches!(class.operator, Some(Join::Difference | Join::Intersection)) {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
                class.operator = Some(Join::Union);
                self.cursor.advance();
                let end = self.operand(flags)?;
                self.range(operand, end, flags)?
            } else {
                self.operand_set(operand)?
            };
            self.join(&mut class, id, flags)?;
        }
    }

    fn close_class(&mut self, class: Class) -> Result<SetId, Error<E>> {
        let id = if let Some(id) = class.result {
            id
        } else {
            self.set(Set::Empty)?
        };
        if class.negative {
            self.set(Set::Not(id))
        } else {
            Ok(id)
        }
    }

    fn operand(&mut self, flags: Flags) -> Result<Operand, Error<E>> {
        if self.cursor.eat(b'\\') {
            let escape = self.escape(flags, Context::Class)?;
            return match escape {
                Escape::Point(cp) => Ok(Operand::Point(cp)),
                Escape::Strings => Ok(Operand::Set(self.strings(flags)?)),
                Escape::Digit(_) | Escape::Word(_) | Escape::Space(_) | Escape::Property(_) => {
                    Ok(Operand::Set(self.set_escape(escape, flags)?))
                }
                Escape::Backref(_) | Escape::NamedBackref | Escape::Boundary(_) => {
                    Err(Error::InvalidState)
                }
            };
        }
        let cp = if flags.unicode_sets() {
            self.cursor.set_character()
        } else {
            self.cursor.point(flags.unicode())
        };
        let cause = if self.cursor.done() {
            Syntax::UnclosedClass
        } else {
            Syntax::Pattern
        };
        Ok(Operand::Point(cp.ok_or(Error::Syntax(cause))?))
    }

    fn operand_set(&mut self, operand: Operand) -> Result<SetId, Error<E>> {
        match operand {
            Operand::Set(id) => Ok(id),
            Operand::Point(cp) => self.set(Set::Range(cp, cp)),
        }
    }

    fn range_dash(&self, flags: Flags) -> bool {
        let mut after = self.cursor.clone();
        if !after.eat(b'-') {
            return false;
        }
        if flags.unicode_sets() {
            after.ascii() != Some(b'-')
        } else {
            after.ascii() != Some(b']')
        }
    }

    fn range(&mut self, left: Operand, right: Operand, flags: Flags) -> Result<SetId, Error<E>> {
        if let (Operand::Point(a), Operand::Point(b)) = (left, right) {
            if a > b {
                return Err(Error::Syntax(Syntax::ReversedRange));
            }
            return self.set(Set::Range(a, b));
        }
        if flags.full_unicode() {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        // Annex B CharacterRangeOrUnion, e.g. [\d-a].
        let left = self.operand_set(left)?;
        let dash = self.operand_set(Operand::Point(u32::from(b'-')))?;
        let first = self.set(Set::Union(left, dash))?;
        let right = self.operand_set(right)?;
        self.set(Set::Union(first, right))
    }

    fn join(&mut self, class: &mut Class, id: SetId, flags: Flags) -> Result<(), Error<E>> {
        if let Some(left) = class.result {
            let set = match class.operator.ok_or(Error::InvalidState)? {
                Join::Union => Set::Union(left, id),
                Join::Intersection => Set::Intersection(left, id),
                Join::Difference => Set::Difference(left, id),
            };
            class.result = Some(self.set(set)?);
        } else {
            class.result = Some(id);
        }
        if self.cursor.ascii() == Some(b']') {
            return Ok(());
        }
        let mut trial = self.cursor.clone();
        let op = if flags.unicode_sets() && trial.eat(b'&') && trial.eat(b'&') {
            if trial.ascii() == Some(b'&') {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            self.cursor = trial;
            Join::Intersection
        } else if flags.unicode_sets() && self.cursor.eat(b'-') {
            if !self.cursor.eat(b'-') {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            Join::Difference
        } else {
            Join::Union
        };
        if self.cursor.ascii() == Some(b']') || class.operator.is_some_and(|prior| prior != op) {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        class.operator = Some(op);
        Ok(())
    }

    /// The string alternatives of a v-mode class disjunction form a set.
    /// A one-code-point member has ordinary single-character semantics.
    fn strings(&mut self, flags: Flags) -> Result<SetId, Error<E>> {
        if !self.cursor.eat(b'{') {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        let mut result = None;
        loop {
            self.tick()?;
            let start = self.used;
            while !matches!(self.cursor.ascii(), Some(b'|' | b'}')) {
                self.tick()?;
                let point = if self.cursor.eat(b'\\') {
                    let Escape::Point(cp) =
                        self.cursor
                            .escape(flags, Context::String, self.captures, &mut || {
                                self.work.tick()
                            })?
                    else {
                        return Err(Error::Syntax(Syntax::Pattern));
                    };
                    cp
                } else {
                    self.cursor
                        .set_character()
                        .ok_or(Error::Syntax(Syntax::Pattern))?
                };
                self.emit_letter(Letter {
                    point,
                    ..Letter::default()
                })?;
            }
            let mut id = if self.used.checked_sub(start) == Some(1) {
                let cp = self
                    .slots
                    .get(start)
                    .and_then(Slot::letter)
                    .ok_or(Error::InvalidState)?;
                self.used = start;
                self.set(Set::Range(cp, cp))?
            } else {
                let text = self.emit_string(start)?;
                self.set(Set::String(text))?
            };
            if let Some(left) = result {
                id = self.set(Set::Union(left, id))?;
            }
            if self.cursor.eat(b'}') {
                return Ok(id);
            }
            self.cursor.advance();
            result = Some(id);
        }
    }
}

/// A sufficient number of slots for a pattern of at most this many UTF-16
/// units. UTF-8 byte length is also a valid upper bound. Each unit pays for
/// at most three slots, including a join and capture or class metadata.
/// A final empty alternative may require one further slot.
pub fn capacity(units: usize) -> Option<usize> {
    units.checked_mul(3)?.checked_add(1)
}

/// Parse a constructor's pattern string. All input-dependent work invokes
/// the caller's cancellation and quota check. Discard scratch upon failure.
pub fn parse<'n, E>(
    pattern: &[u16],
    flags: Flags,
    slots: &'n mut [Slot],
    step: impl FnMut() -> Result<(), E>,
) -> Result<Pattern<'n>, Error<E>> {
    Parser::new(Cursor::pattern(pattern), flags, slots, step)?.parse(flags)
}

/// Keep capture counting, name decoding and duplicate checks resumable,
/// including forward references and arbitrarily nested disjunctions.
pub async fn parse_runtime<'n, E>(
    pattern: &[u16],
    flags: Flags,
    slots: &'n mut [Slot],
    mut work: impl Work<Error = E>,
) -> Result<Pattern<'n>, Error<E>> {
    let cursor = Cursor::pattern(pattern);
    let mut scan = CaptureScan::default();
    let mut source = cursor.clone();
    while !source.done() {
        work.step().await.map_err(Error::Work)?;
        source.count_unit(flags, &mut scan)?;
    }
    let used = usize::try_from(scan.captures.count).map_err(|_| Error::Overflow)?;
    for slot in slots.get_mut(..used).ok_or(Error::Capacity)? {
        work.step().await.map_err(Error::Work)?;
        *slot = Slot::default();
    }
    let mut parser = Parser::counted(cursor, slots, work, scan.captures, used);
    let mut branch = Branch::new(Group::Plain, flags, parser.next);
    loop {
        parser.work.step().await.map_err(Error::Work)?;
        if parser.cursor.done() && parser.pending.is_none() {
            return parser.finish(branch, flags);
        }
        branch = parser.term(branch)?;
    }
}

/// Parse packed little-endian UTF-16 literal operands. Truncated units
/// are rejected and lone surrogates keep their exact spelling.
pub fn parse_encoded<'n, E>(
    pattern: &[u8],
    flags: &[u8],
    slots: &'n mut [Slot],
    step: impl FnMut() -> Result<(), E>,
) -> Result<Pattern<'n>, Error<E>> {
    let (cursor, flags) = Cursor::encoded(pattern, flags).ok_or(Error::Syntax(Syntax::Pattern))?;
    Parser::new(cursor, flags, slots, step)?.parse(flags)
}

/// Charge only the current parser. Historical comparisons poll for
/// cancellation but never replay or charge the old quadratic walks.
pub fn verify_encoded<E>(
    pattern: &[u8],
    flags: &[u8],
    slots: &mut [Slot],
    legacy: &mut Option<LegacyWork>,
    mut spend: impl FnMut(usize) -> Result<(), E>,
) -> Result<(), Error<E>> {
    let Some(work) = legacy else {
        return parse_encoded(pattern, flags, slots, || spend(1)).map(|_| ());
    };
    let (cursor, flags) = Cursor::encoded(pattern, flags).ok_or(Error::Syntax(Syntax::Pattern))?;
    let mut current = Some(0);
    let mut probes = Some(0);
    let meter = Meter {
        spend: &mut spend,
        current: &mut current,
        probes: &mut probes,
    };
    let parsed = Parser::new(cursor, flags, slots, meter)?.parse(flags)?;
    let captures = parsed.captures;
    let used = parsed.slots.len();
    let slots = slots.get_mut(..used).ok_or(Error::InvalidState)?;
    let current = current.ok_or(Error::Overflow)?;
    let base = current
        .checked_sub(probes.ok_or(Error::Overflow)?)
        .ok_or(Error::InvalidState)?;
    let late = Lookups::account(slots, captures, base, || spend(0))?;
    work.current = work.current.checked_add(current).ok_or(Error::Overflow)?;
    work.late = work.late.and_then(|n| n.checked_add(late?));
    // A later writer can have a small charge even when the all-pairs
    // sum overflows. Stop counting as soon as the saved total rules it out.
    let remaining = work
        .early
        .and_then(|spent| work.saved.checked_sub(spent)?.checked_sub(late?));
    work.early = remaining
        .map(|limit| Prefix::account(slots, captures, limit, || spend(0)))
        .transpose()?
        .flatten()
        .and_then(|left| work.saved.checked_sub(left));
    Ok(())
}

/// Parse one complete token including both slash delimiters and flags.
pub fn parse_literal<'n, 's, E>(
    literal: impl Into<jillclimb_utf16::SourceText<'s>>,
    slots: &'n mut [Slot],
    step: impl FnMut() -> Result<(), E>,
) -> Result<Pattern<'n>, Error<E>> {
    let (cursor, flags) = Cursor::checked_literal(literal).map_err(Error::Syntax)?;
    Parser::new(cursor, flags, slots, step)?.parse(flags)
}
