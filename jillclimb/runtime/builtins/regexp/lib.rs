//! Parse ECMAScript regular expressions into immutable, non-recursive patterns.

#![no_std]

use core::future::Future;
use core::num::NonZeroUsize;

use jillclimb_character::{is_identifier_part, is_identifier_start};
use jillclimb_regexp_properties::{MAX_EXPRESSION_LEN, MAX_SEQUENCE_UNITS, Property};
use jillclimb_regexp_text::{Captures, Context, Cursor, Escape, Quantifier};

pub use jillclimb_regexp_text::{Error, Flags, Syntax};

/// Charge scans within a term synchronously. A running interpreter can
/// also suspend between terms without losing the parse stack or cursor.
pub trait Work {
    type Error;

    fn tick(&mut self) -> Result<(), Self::Error>;

    fn step(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send
    where
        Self: Send,
    {
        async { self.tick() }
    }
}

impl<E, F: FnMut() -> Result<(), E>> Work for F {
    type Error = E;

    fn tick(&mut self) -> Result<(), E> {
        self()
    }
}

/// Syntax available to a regular expression parser. Script strictness
/// is independent of whether Annex B pattern extensions are enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatternGrammar {
    edition: u16,
    annex_b: bool,
}

impl PatternGrammar {
    pub const CURRENT: Self = Self {
        edition: u16::MAX,
        annex_b: true,
    };

    /// Accept the fifth edition or an annual edition, beginning with ES2015.
    pub const fn new(edition: u16, annex_b: bool) -> Option<Self> {
        if edition == 5 || edition >= 2015 {
            Some(Self { edition, annex_b })
        } else {
            None
        }
    }

    const fn flags(self, flags: Flags) -> bool {
        (self.edition >= 2015 || !(flags.unicode() || flags.sticky()))
            && (self.edition >= 2018 || !flags.dot_all())
            && (self.edition >= 2022 || !flags.indices())
            && (self.edition >= 2024 || !flags.unicode_sets())
    }
}

/// Child references point into the same arena. The parser always emits
/// children before parents and never retains a reference to the source.
#[derive(Clone, Copy, Debug)]
pub struct Pattern<'n> {
    slots: &'n [Slot],
    flags: Flags,
    root: Id,
    captures: u32,
}

impl<'n> Pattern<'n> {
    pub const fn flags(self) -> Flags {
        self.flags
    }

    pub const fn root(self) -> Id {
        self.root
    }

    pub const fn captures(self) -> u32 {
        self.captures
    }

    pub fn node(self, id: Id) -> Option<Node> {
        let Entry::Node(node) = self.slots.get(id.index())?.0 else {
            return None;
        };
        Some(node)
    }

    pub fn set(self, id: Id) -> Option<Set> {
        Some(self.set_info(id)?.set)
    }

    pub fn max_units(self, id: Id) -> Option<usize> {
        Some(self.set_info(id)?.max_units)
    }

    pub fn may_contain_strings(self, id: Id) -> bool {
        self.set_info(id).is_some_and(|info| info.strings)
    }

    fn set_info(self, id: Id) -> Option<SetInfo> {
        let Entry::Set(info) = self.slots.get(id.index())?.0 else {
            return None;
        };
        Some(info)
    }

    /// One-based capture numbers. Equal decoded names have the same ID.
    pub fn name(self, capture: u32) -> Option<Id> {
        if capture > self.captures {
            return None;
        }
        let Entry::Named(name) = self.slots.get(capture_index(capture)?)?.0 else {
            return None;
        };
        Some(name)
    }

    /// Decoded code points of a group name or a class string.
    pub fn letters(self, id: Id) -> Option<&'n [Slot]> {
        let end = id.index();
        let (Entry::String(start) | Entry::Name(Name { start, .. })) = self.slots.get(end)?.0
        else {
            return None;
        };
        self.slots.get(start..end)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Id(NonZeroUsize);

impl Id {
    const fn index(self) -> usize {
        self.0.get().saturating_sub(1)
    }
}

/// Local flags include all enclosing modifier groups.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Node {
    Empty,
    Sequence(Id, Id),
    Choice(Id, Id),
    Literal(u32, Flags),
    Dot(Flags),
    Class(Id, Flags),
    Start(Flags),
    End(Flags),
    Boundary {
        negative: bool,
        flags: Flags,
    },
    Look {
        body: Id,
        negative: bool,
        behind: bool,
    },
    /// Each iteration clears captures in the half-open range first..end.
    Repeat {
        body: Id,
        min: u64,
        max: Option<u64>,
        lazy: bool,
        first: u32,
        end: u32,
    },
    Capture(u32, Id),
    Backref(u32, Flags),
    NamedBackref(Id, Flags),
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
    String(Id),
    Union(Id, Id),
    Intersection(Id, Id),
    Difference(Id, Id),
    Not(Id),
}

/// Host-provided storage. No slot can hold a pointer to another allocation.
#[derive(Clone, Copy, Debug, Default)]
pub struct Slot(Entry);

impl Slot {
    pub const fn letter(&self) -> Option<u32> {
        if let Entry::Letter(value) = self.0 {
            Some(value)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum Entry {
    #[default]
    Unnamed,
    Named(Id),
    Node(Node),
    Set(SetInfo),
    Letter(u32),
    String(usize),
    Name(Name),
    Branch(Branch),
    Class(Class),
}

#[derive(Clone, Copy, Debug)]
struct Name {
    start: usize,
    previous: Option<Id>,
    last_capture: u32,
}

#[derive(Clone, Copy, Debug)]
struct Branch {
    kind: Group,
    flags: Flags,
    first: u32,
    cut: u32,
    sequence: Option<Id>,
    choice: Option<Id>,
}

impl Branch {
    const fn new(kind: Group, flags: Flags, next: u32) -> Self {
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
    const fn disjoint(self, previous: u32) -> bool {
        self.first <= previous && previous < self.cut
    }
}

#[derive(Clone, Copy, Debug)]
enum Group {
    Plain,
    Capture(u32),
    Look { negative: bool, behind: bool },
}

#[derive(Clone, Copy, Debug)]
struct Class {
    negative: bool,
    result: Option<Id>,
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
    Set(Id),
}

// Captures then pattern nodes grow from the front. Open groups and
// nested classes grow from the back. Neither end can overwrite the other.
struct Parser<'p, 'n, F> {
    grammar: PatternGrammar,
    cursor: Cursor<'p>,
    slots: &'n mut [Slot],
    used: usize,
    stack: usize,
    names: Option<Id>,
    captures: Captures,
    next: u32,
    work: F,
}

impl<'p, 'n, E, F: Work<Error = E>> Parser<'p, 'n, F> {
    fn new(
        cursor: Cursor<'p>,
        flags: Flags,
        slots: &'n mut [Slot],
        mut work: F,
    ) -> Result<Self, Error<E>> {
        let captures = cursor.clone().captures(flags, &mut || work.tick())?;
        let used = usize::try_from(captures.count).map_err(|_| Error::Overflow)?;
        let stack = slots.len();
        for slot in slots.get_mut(..used).ok_or(Error::Capacity)? {
            work.tick().map_err(Error::Work)?;
            *slot = Slot::default();
        }
        Ok(Self {
            grammar: PatternGrammar::CURRENT,
            cursor,
            slots,
            used,
            stack,
            names: None,
            captures,
            next: 1,
            work,
        })
    }

    fn tick(&mut self) -> Result<(), Error<E>> {
        self.work.tick().map_err(Error::Work)
    }

    fn emit(&mut self, entry: Entry) -> Result<Id, Error<E>> {
        if self.used >= self.stack {
            return Err(Error::Capacity);
        }
        *self.slots.get_mut(self.used).ok_or(Error::Capacity)? = Slot(entry);
        self.used = self.used.checked_add(1).ok_or(Error::Overflow)?;
        Ok(Id(NonZeroUsize::new(self.used).ok_or(Error::InvalidState)?))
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
            .ok_or(Error::Syntax(Syntax::Pattern))?
            .0;
        self.stack = self.stack.checked_add(1).ok_or(Error::Overflow)?;
        Ok(entry)
    }

    fn node(&mut self, node: Node) -> Result<Id, Error<E>> {
        self.emit(Entry::Node(node))
    }

    fn parse(mut self, flags: Flags) -> Result<Pattern<'n>, Error<E>> {
        let mut branch = Branch::new(Group::Plain, flags, self.next);
        loop {
            self.tick()?;
            if self.cursor.done() {
                return self.finish(branch, flags);
            }
            branch = self.term(branch)?;
        }
    }

    fn finish(mut self, branch: Branch, flags: Flags) -> Result<Pattern<'n>, Error<E>> {
        if self.stack != self.slots.len() {
            return Err(Error::Syntax(Syntax::Pattern));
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
        if self.cursor.eat(b'|') {
            branch.choice = Some(self.finish_branch(branch)?);
            branch.sequence = None;
            branch.cut = self.next;
        } else if self.cursor.eat(b'(') {
            self.push(Entry::Branch(branch))?;
            branch = self.open_group(branch.flags)?;
        } else if self.cursor.eat(b')') {
            let Entry::Branch(mut parent) = self.pop()? else {
                return Err(Error::InvalidState);
            };
            self.close_group(&mut parent, branch)?;
            branch = parent;
        } else {
            let node = self.atom(branch.flags)?;
            let can_repeat = !matches!(node, Node::Start(_) | Node::End(_) | Node::Boundary { .. });
            let id = self.node(node)?;
            self.append(&mut branch, id, self.next, can_repeat)?;
        }
        Ok(branch)
    }

    fn finish_branch(&mut self, branch: Branch) -> Result<Id, Error<E>> {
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
        mut id: Id,
        first: u32,
        can_repeat: bool,
    ) -> Result<(), Error<E>> {
        let quantifier = self.quantifier(can_repeat)?;
        if let Some(q) = quantifier {
            id = self.node(Node::Repeat {
                body: id,
                min: q.min,
                max: q.max,
                lazy: q.lazy,
                first,
                end: self.next,
            })?;
        }
        if let Some(left) = branch.sequence {
            id = self.node(Node::Sequence(left, id))?;
        }
        branch.sequence = Some(id);
        // An unconsumed brace after a term is a malformed suffix in Unicode
        // mode. After a complete quantifier it starts a new term instead.
        if quantifier.is_none()
            && (!self.grammar.annex_b || branch.flags.full_unicode())
            && self.cursor.ascii() == Some(b'{')
        {
            // Charge the term at the brace before reporting the failure.
            self.tick()?;
            return Err(Error::Syntax(Syntax::Quantifier));
        }
        Ok(())
    }

    fn open_group(&mut self, mut flags: Flags) -> Result<Branch, Error<E>> {
        let kind = if self.cursor.eat(b'?') {
            let behind = self.cursor.eat(b'<');
            if behind && self.grammar.edition < 2018 {
                return Err(Error::Syntax(Syntax::Pattern));
            }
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
                let name = self.name()?;
                self.define(name)?;
                Group::Capture(self.next)
            } else {
                if self.grammar.edition < 2025 && self.cursor.ascii() != Some(b':') {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
                flags = self
                    .cursor
                    .modifiers(flags)
                    .ok_or(Error::Syntax(Syntax::Pattern))?;
                Group::Plain
            }
        } else {
            Group::Capture(self.next)
        };
        if matches!(kind, Group::Capture(_)) {
            if self.next > self.captures.count {
                return Err(Error::InvalidState);
            }
            self.next = self.next.checked_add(1).ok_or(Error::Overflow)?;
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
                self.grammar.annex_b && !behind && !branch.flags.full_unicode(),
            ),
        };
        self.append(parent, id, first, can_repeat)
    }

    fn name(&mut self) -> Result<Id, Error<E>> {
        let start = self.used;
        let first = self.cursor.name_character(&mut || self.work.tick())?;
        if !is_identifier_start(first) {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        self.emit(Entry::Letter(u32::from(first)))?;
        while !self.cursor.eat(b'>') {
            self.tick()?;
            let ch = self.cursor.name_character(&mut || self.work.tick())?;
            if !is_identifier_part(ch) {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            self.emit(Entry::Letter(u32::from(ch)))?;
        }
        let mut previous = self.names;
        while let Some(id) = previous {
            self.tick()?;
            let name = self.read_name(id)?;
            if self.same_text(start, name.start, id.index())? {
                self.used = start;
                return Ok(id);
            }
            previous = name.previous;
        }
        let id = self.emit(Entry::Name(Name {
            start,
            previous: self.names,
            last_capture: 0,
        }))?;
        self.names = Some(id);
        Ok(id)
    }

    fn read_name(&self, id: Id) -> Result<Name, Error<E>> {
        if let Some(Slot(Entry::Name(name))) = self.slots.get(id.index()) {
            Ok(*name)
        } else {
            Err(Error::InvalidState)
        }
    }

    fn same_text(&mut self, start: usize, from: usize, to: usize) -> Result<bool, Error<E>> {
        let left = self
            .slots
            .get(start..self.used)
            .ok_or(Error::InvalidState)?;
        let right = self.slots.get(from..to).ok_or(Error::InvalidState)?;
        if left.len() != right.len() {
            return Ok(false);
        }
        for (l, r) in left.iter().zip(right) {
            self.work.tick().map_err(Error::Work)?;
            if l.letter() != r.letter() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn define(&mut self, id: Id) -> Result<(), Error<E>> {
        let mut name = self.read_name(id)?;
        // Only the latest occurrence needs checking. For A, B, C in
        // source order, the disjunctions separating A/B and B/C both
        // enclose B. The outer one therefore also separates A and C.
        if name.last_capture != 0 {
            self.tick()?;
            if self.grammar.edition < 2025 || !self.disjoint(name.last_capture)? {
                return Err(Error::Syntax(Syntax::Pattern));
            }
        }
        let index = capture_index(self.next).ok_or(Error::InvalidState)?;
        *self.slots.get_mut(index).ok_or(Error::InvalidState)? = Slot(Entry::Named(id));
        name.last_capture = self.next;
        *self.slots.get_mut(id.index()).ok_or(Error::InvalidState)? = Slot(Entry::Name(name));
        Ok(())
    }

    // ECMA-262 MightBothParticipate. The stack includes the immediate
    // parent of the opening capture, then every enclosing disjunction.
    fn disjoint(&mut self, previous: u32) -> Result<bool, Error<E>> {
        for slot in self.slots.get(self.stack..).ok_or(Error::InvalidState)? {
            self.work.tick().map_err(Error::Work)?;
            let Entry::Branch(branch) = slot.0 else {
                return Err(Error::InvalidState);
            };
            if branch.disjoint(previous) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn check_references(&mut self) -> Result<(), Error<E>> {
        if self.next.checked_sub(1) != Some(self.captures.count) {
            return Err(Error::InvalidState);
        }
        let mut names = self.names;
        while let Some(id) = names {
            self.tick()?;
            let name = self.read_name(id)?;
            if name.last_capture == 0 {
                return Err(Error::Syntax(Syntax::Backreference));
            }
            names = name.previous;
        }
        Ok(())
    }

    fn atom(&mut self, flags: Flags) -> Result<Node, Error<E>> {
        match self.cursor.ascii() {
            Some(b'*' | b'+' | b'?') => return Err(Error::Syntax(Syntax::AtomCharacter)),
            Some(b']' | b'}' | b'{') if !self.grammar.annex_b || flags.full_unicode() => {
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
            return Ok(Node::Start(flags));
        }
        if self.cursor.eat(b'$') {
            return Ok(Node::End(flags));
        }
        if self.cursor.eat(b'.') {
            return Ok(Node::Dot(flags));
        }
        if self.cursor.eat(b'[') {
            return Ok(Node::Class(self.class(flags)?, flags));
        }
        if self.cursor.eat(b'\\') {
            let escape = self.escape(flags, Context::Atom)?;
            return match escape {
                Escape::Point(point) => Ok(Node::Literal(point, flags)),
                Escape::Boundary(negative) => Ok(Node::Boundary { negative, flags }),
                Escape::Backref(n) => Ok(Node::Backref(n, flags)),
                Escape::NamedBackref => {
                    if !self.grammar.annex_b && !flags.full_unicode() && self.grammar.edition < 2023
                    {
                        return Err(Error::Syntax(Syntax::Backreference));
                    }
                    Ok(Node::NamedBackref(self.name()?, flags))
                }
                Escape::Digit(_) | Escape::Word(_) | Escape::Space(_) | Escape::Property(_) => {
                    Ok(Node::Class(self.set_escape(escape, flags)?, flags))
                }
                Escape::Strings => Err(Error::InvalidState),
            };
        }
        let cp = self
            .cursor
            .point(flags.full_unicode())
            .ok_or(Error::Syntax(Syntax::Pattern))?;
        Ok(Node::Literal(cp, flags))
    }

    fn set_info(&self, id: Id) -> Result<SetInfo, Error<E>> {
        if let Some(Slot(Entry::Set(info))) = self.slots.get(id.index()) {
            Ok(*info)
        } else {
            Err(Error::InvalidState)
        }
    }

    fn set(&mut self, set: Set) -> Result<Id, Error<E>> {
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
        self.emit(Entry::Set(SetInfo {
            set,
            strings,
            max_units,
        }))
    }

    fn escape(&mut self, flags: Flags, context: Context) -> Result<Escape, Error<E>> {
        // In the non-Unicode grammar without Annex B, an identity escape
        // cannot be an ID_Continue character. ASCII is handled by the cursor.
        if !self.grammar.annex_b
            && !flags.full_unicode()
            && self.cursor.ascii().is_none()
            && self
                .cursor
                .clone()
                .point(false)
                .and_then(char::from_u32)
                .is_some_and(is_identifier_part)
        {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        self.cursor.escape_in(
            flags,
            context,
            self.captures,
            self.grammar.annex_b,
            &mut || self.work.tick(),
        )
    }

    fn set_escape(&mut self, escape: Escape, flags: Flags) -> Result<Id, Error<E>> {
        let (set, negative) = match escape {
            Escape::Digit(invert) => (Set::Digit, invert),
            Escape::Space(invert) => (Set::Space, invert),
            Escape::Word(invert) => (Set::Word, invert),
            Escape::Property(invert) => {
                if self.grammar.edition < 2018 {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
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

    fn class(&mut self, flags: Flags) -> Result<Id, Error<E>> {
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

    fn close_class(&mut self, class: Class) -> Result<Id, Error<E>> {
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
        Ok(Operand::Point(cp.ok_or(Error::Syntax(Syntax::Pattern))?))
    }

    fn operand_set(&mut self, operand: Operand) -> Result<Id, Error<E>> {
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

    fn range(&mut self, left: Operand, right: Operand, flags: Flags) -> Result<Id, Error<E>> {
        if let (Operand::Point(a), Operand::Point(b)) = (left, right) {
            if a > b {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            return self.set(Set::Range(a, b));
        }
        if !self.grammar.annex_b || flags.full_unicode() {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        // Annex B CharacterRangeOrUnion, e.g. [\d-a].
        let left = self.operand_set(left)?;
        let dash = self.operand_set(Operand::Point(u32::from(b'-')))?;
        let first = self.set(Set::Union(left, dash))?;
        let right = self.operand_set(right)?;
        self.set(Set::Union(first, right))
    }

    fn join(&mut self, class: &mut Class, id: Id, flags: Flags) -> Result<(), Error<E>> {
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
    fn strings(&mut self, flags: Flags) -> Result<Id, Error<E>> {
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
                self.emit(Entry::Letter(point))?;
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
                let text = self.emit(Entry::String(start))?;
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

/// Runtime patterns can revisit earlier names and enclosing groups for
/// each new capture. Settle those scans before starting another term.
pub async fn parse_runtime<'n, E>(
    pattern: &[u16],
    flags: Flags,
    slots: &'n mut [Slot],
    work: impl Work<Error = E> + Send,
) -> Result<Pattern<'n>, Error<E>> {
    let mut parser = Parser::new(Cursor::pattern(pattern), flags, slots, work)?;
    let mut branch = Branch::new(Group::Plain, flags, parser.next);
    loop {
        parser.work.step().await.map_err(Error::Work)?;
        if parser.cursor.done() {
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

/// Parse one complete token including both slash delimiters and flags.
pub fn parse_literal<'n, 's, E>(
    literal: impl Into<jillclimb_utf16::SourceText<'s>>,
    slots: &'n mut [Slot],
    step: impl FnMut() -> Result<(), E>,
) -> Result<Pattern<'n>, Error<E>> {
    parse_literal_in(literal, slots, PatternGrammar::CURRENT, step)
}

/// Apply the requested edition to the flags and to parsed productions,
/// so punctuation in a character class or escaped text is never a group.
pub fn parse_literal_in<'n, 's, E>(
    literal: impl Into<jillclimb_utf16::SourceText<'s>>,
    slots: &'n mut [Slot],
    grammar: PatternGrammar,
    step: impl FnMut() -> Result<(), E>,
) -> Result<Pattern<'n>, Error<E>> {
    let (cursor, flags) = Cursor::literal(literal).ok_or(Error::Syntax(Syntax::Pattern))?;
    if !grammar.flags(flags) {
        return Err(Error::Syntax(Syntax::Pattern));
    }
    let mut parser = Parser::new(cursor, flags, slots, step)?;
    parser.grammar = grammar;
    parser.parse(flags)
}

fn capture_index(number: u32) -> Option<usize> {
    usize::try_from(number.checked_sub(1)?).ok()
}
