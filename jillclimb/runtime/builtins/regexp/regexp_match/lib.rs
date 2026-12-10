//! ECMA-262 pattern matching with explicit continuations and backtracking.

#![no_std]

use core::ops::Range;

use jillclimb_regexp::{Error, Flags, Id, Node, Pattern, Set};
use jillclimb_regexp_character::{Character, canonicalize, line, word};
use jillclimb_utf16::CodePoint;

/// One search on an immutable pattern and subject. Indices count UTF-16 units.
pub struct Matcher<'a> {
    pattern: Pattern<'a>,
    input: &'a [u16],
    start: usize,
    anchored: Option<bool>,
    state: State,
    height: usize,
    pending: Option<Entry>,
    candidate: Option<Candidate>,
    scan: Option<Scan>,
}

impl<'a> Matcher<'a> {
    pub fn new(pattern: Pattern<'a>, input: &'a [u16], last_index: usize) -> Self {
        let flags = pattern.flags();
        let mut start = if flags.global() || flags.sticky() {
            last_index
        } else {
            0
        };
        // Either unit of a surrogate pair identifies the same input character.
        if flags.full_unicode() && splits_pair(input, start) {
            start = start.saturating_sub(1);
        }
        Self {
            pattern,
            input,
            start,
            anchored: None,
            state: State::new(start),
            height: 0,
            pending: None,
            candidate: None,
            scan: None,
        }
    }

    /// Supply exclusive scratch storage and charge work (including cancellation).
    /// On `NeedSpace`, preserve the entire prefix in the larger buffer and resume
    /// with the same budget. All other outcomes, including errors, are terminal.
    pub fn run<'w, E>(
        &mut self,
        scratch: &'w mut [Frame],
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Outcome<'w>, Error<E>> {
        self.advance(scratch, || step().map(|()| true))?
            .ok_or(Error::InvalidState)
    }

    /// Refusing a unit pauses immediately before that transition. Keep the
    /// matcher and scratch intact and grant more work to continue the search.
    pub fn advance<'w, E>(
        &mut self,
        scratch: &'w mut [Frame],
        mut step: impl FnMut() -> Result<bool, E>,
    ) -> Result<Option<Outcome<'w>>, Error<E>> {
        let result = self.drive(scratch, &mut step);
        if !matches!(result, Ok(None | Some(Outcome::NeedSpace(_)))) {
            self.state.action = Action::Done;
        }
        result
    }

    fn drive<'w, E>(
        &mut self,
        scratch: &'w mut [Frame],
        step: &mut impl FnMut() -> Result<bool, E>,
    ) -> Result<Option<Outcome<'w>>, Error<E>> {
        if matches!(self.state.action, Action::Done) {
            return Err(Error::InvalidState);
        }
        if scratch.len() < self.height {
            return Err(Error::Capacity);
        }
        // An exact one-unit pattern needs no captures, continuations or
        // backtracking. Meter each candidate even when no unit matches.
        if let Some(Node::Literal(point, flags)) = self.pattern.node(self.pattern.root())
            && !flags.ignore_case()
            && !flags.full_unicode()
            && !self.pattern.flags().sticky()
        {
            if matches!(self.state.action, Action::Search) {
                if !step().map_err(Error::Work)? {
                    return Ok(None);
                }
                self.state.action = Action::Init;
            }
            let mut at = self.start;
            while let Some(&unit) = self.input.get(at) {
                if !step().map_err(Error::Work)? {
                    self.start = at;
                    return Ok(None);
                }
                let end = at.checked_add(1).ok_or(Error::Overflow)?;
                if u32::from(unit) == point {
                    return Ok(Some(Outcome::Matched(Match {
                        whole: at..end,
                        groups: &[],
                    })));
                }
                at = end;
            }
            return Ok(Some(Outcome::NoMatch));
        }
        let count = usize::try_from(self.pattern.captures()).map_err(|_| Error::Overflow)?;
        loop {
            if self.height > scratch.len() {
                return Ok(Some(Outcome::NeedSpace(self.height)));
            }
            if let Some(entry) = self.pending.take() {
                *scratch
                    .get_mut(index(self.height)?)
                    .ok_or(Error::InvalidState)? = Frame(entry);
            }
            if !step().map_err(Error::Work)? {
                return Ok(None);
            }
            self.state.action = match self.state.action {
                Action::Search => {
                    if self.start > self.input.len() {
                        return Ok(Some(Outcome::NoMatch));
                    }
                    self.height = count;
                    Action::Init
                }
                Action::Init if count == 0 => Action::Visit(self.pattern.root()),
                Action::Init => Action::InitGroup(count),
                Action::InitGroup(left) => {
                    let i = index(left)?;
                    *scratch.get_mut(i).ok_or(Error::InvalidState)? = Frame(Entry::Group(None));
                    if i == 0 {
                        Action::Visit(self.pattern.root())
                    } else {
                        Action::InitGroup(i)
                    }
                }
                Action::Visit(id) => self.visit(id, scratch)?,
                Action::Named(name, flags, number) => {
                    if self.pattern.name(number) == Some(name)
                        && let Some(span) = *group(scratch, number)?
                    {
                        self.reference(Some(span), flags)?
                    } else if number < self.pattern.captures() {
                        Action::Named(name, flags, number.checked_add(1).ok_or(Error::Overflow)?)
                    } else {
                        Action::Resume
                    }
                }
                Action::Scan => self.scan()?,
                Action::Resume if self.state.continuation == 0 => {
                    return Ok(Some(Outcome::Matched(Match {
                        whole: self.start..self.state.at,
                        groups: scratch.get(..count).ok_or(Error::InvalidState)?,
                    })));
                }
                Action::Resume => self.resume(scratch)?,
                Action::Backtrack if self.state.choice == 0 => {
                    let flags = self.pattern.flags();
                    if flags.sticky()
                        || self.anchored == Some(true)
                        || self.start == self.input.len()
                    {
                        return Ok(Some(Outcome::NoMatch));
                    }
                    let (_, next) = Direction::Forward
                        .read(self.input, self.start, flags)
                        .ok_or(Error::InvalidState)?;
                    self.start = next;
                    self.state = State::new(next);
                    Action::Search
                }
                Action::Backtrack => self.backtrack(scratch)?,
                Action::Look(body, direction) => {
                    self.then(Return::Look(self.state.choice))?;
                    self.state.direction = direction;
                    Action::Visit(body)
                }
                Action::Shorten(flags, stop) => {
                    let (_, to) = self
                        .state
                        .direction
                        .reverse()
                        .read(self.input, self.state.at, flags)
                        .ok_or(Error::InvalidState)?;
                    self.state.at = to;
                    self.endpoints(flags, stop)?
                }
                Action::Repeat(id, count) => self.repeat(id, count)?,
                Action::Enter(id, count) => self.enter(id, count)?,
                Action::Clear(body, first, end) => {
                    self.save(scratch, first, None)?;
                    let next = first.checked_add(1).ok_or(Error::Overflow)?;
                    if next < end {
                        Action::Clear(body, next, end)
                    } else {
                        Action::Visit(body)
                    }
                }
                Action::Class(id, flags, to) => {
                    self.candidate = Some(Candidate {
                        id,
                        flags,
                        to,
                        base: self.height,
                    });
                    Action::Test(id)
                }
                Action::Test(id) => self.test(id)?,
                Action::Truth(value) => self.truth(scratch, value)?,
                Action::Done => return Err(Error::InvalidState),
            };
        }
    }

    // Each transition appends at most one frame. Deferring the write lets a
    // suspended search resume without replaying or charging a transition twice.
    fn push<E>(&mut self, entry: Entry) -> Result<usize, Error<E>> {
        if self.pending.is_some() {
            return Err(Error::InvalidState);
        }
        self.height = self.height.checked_add(1).ok_or(Error::Overflow)?;
        self.pending = Some(entry);
        Ok(self.height)
    }

    fn then<E>(&mut self, action: Return) -> Result<(), Error<E>> {
        self.state.continuation = self.push(Entry::Control(action, self.state.continuation))?;
        Ok(())
    }

    fn choose<E>(&mut self, retry: Action) -> Result<(), Error<E>> {
        self.state.choice = self.push(Entry::Choice(State {
            action: retry,
            ..self.state
        }))?;
        Ok(())
    }

    fn save<E>(
        &mut self,
        scratch: &mut [Frame],
        number: u32,
        value: Option<Span>,
    ) -> Result<(), Error<E>> {
        let slot = group(scratch, number)?;
        if self.state.choice != 0 && *slot != value {
            self.push(Entry::Undo(number, *slot))?;
        }
        *slot = value;
        Ok(())
    }

    fn backtrack<E>(&mut self, scratch: &mut [Frame]) -> Result<Action, Error<E>> {
        let depth = self.height;
        self.height = index(depth)?;
        let entry = scratch.get(self.height).ok_or(Error::InvalidState)?.0;
        if depth == self.state.choice {
            let Entry::Choice(saved) = entry else {
                return Err(Error::InvalidState);
            };
            self.state = saved;
            return Ok(saved.action);
        }
        if let Entry::Undo(number, old) = entry {
            *group(scratch, number)? = old;
        }
        Ok(Action::Backtrack)
    }

    fn resume<E>(&mut self, scratch: &mut [Frame]) -> Result<Action, Error<E>> {
        let depth = self.state.continuation;
        let at = index(depth)?;
        let Entry::Control(action, previous) = scratch.get(at).ok_or(Error::InvalidState)?.0 else {
            return Err(Error::InvalidState);
        };
        self.state.continuation = previous;
        // A later choice may still point to this continuation.
        if depth == self.height {
            self.height = at;
        }
        match action {
            Return::Visit(id) => Ok(Action::Visit(id)),
            Return::Capture(number, begin) => {
                self.save(scratch, number, Some(Span::between(begin, self.state.at)))?;
                Ok(Action::Resume)
            }
            Return::Repeat(id, count, begin) => {
                let Some(Node::Repeat { min, .. }) = self.pattern.node(id) else {
                    return Err(Error::InvalidState);
                };
                // RepeatMatcher rejects a zero-width optional iteration and
                // can still try a different path through the same atom.
                if count >= min && self.state.at == begin {
                    return Ok(Action::Backtrack);
                }
                let next = count.checked_add(1).ok_or(Error::Overflow)?;
                Ok(Action::Repeat(id, next))
            }
            Return::Look(checkpoint) => {
                let at = index(checkpoint)?;
                let Entry::Choice(outer) = scratch.get(at).ok_or(Error::InvalidState)?.0 else {
                    return Err(Error::InvalidState);
                };
                // A successful assertion is atomic. Discard its alternatives,
                // retaining the undo trail if an outer choice might need it.
                self.state = outer;
                if outer.choice == 0 {
                    self.height = at;
                }
                Ok(Action::require(matches!(outer.action, Action::Backtrack)))
            }
        }
    }

    fn repeat<E>(&mut self, id: Id, count: u64) -> Result<Action, Error<E>> {
        let Some(Node::Repeat { min, max, lazy, .. }) = self.pattern.node(id) else {
            return Err(Error::InvalidState);
        };
        // The parser uses u64::MAX for larger decimal repetition bounds.
        if count == u64::MAX {
            return Err(Error::Overflow);
        }
        if Some(count) == max {
            return Ok(Action::Resume);
        }
        let enter = Action::Enter(id, count);
        if count < min {
            return Ok(enter);
        }
        if lazy {
            self.choose(enter)?;
            Ok(Action::Resume)
        } else {
            self.choose(Action::Resume)?;
            Ok(enter)
        }
    }

    fn enter<E>(&mut self, id: Id, count: u64) -> Result<Action, Error<E>> {
        let Some(Node::Repeat {
            body, first, end, ..
        }) = self.pattern.node(id)
        else {
            return Err(Error::InvalidState);
        };
        self.then(Return::Repeat(id, count, self.state.at))?;
        Ok(if first < end {
            Action::Clear(body, first, end)
        } else {
            Action::Visit(body)
        })
    }

    fn visit<E>(&mut self, id: Id, scratch: &mut [Frame]) -> Result<Action, Error<E>> {
        let at = self.state.at;
        let direction = self.state.direction;
        let node = self.pattern.node(id).ok_or(Error::InvalidState)?;
        // A mandatory leading ^ without multiline cannot succeed on retry.
        // Sequence and capture preserve this requirement; a choice, repeat
        // or lookaround can make the assertion optional or change its position.
        if self.anchored.is_none() && !matches!(node, Node::Sequence(..) | Node::Capture(..)) {
            self.anchored = Some(matches!(node, Node::Start(flags) if !flags.multiline()));
        }
        Ok(match node {
            Node::Empty => Action::Resume,
            Node::Sequence(left, right) => {
                let (first, second) = match direction {
                    Direction::Forward => (left, right),
                    Direction::Backward => (right, left),
                };
                self.then(Return::Visit(second))?;
                Action::Visit(first)
            }
            Node::Choice(left, right) => {
                self.choose(Action::Visit(right))?;
                Action::Visit(left)
            }
            Node::Repeat {
                body,
                min,
                max,
                lazy,
                first,
                end,
            } => {
                if !lazy
                    && first == end
                    && let Some(atom) = Character::atom(
                        self.pattern,
                        self.pattern.node(body).ok_or(Error::InvalidState)?,
                    )
                {
                    if max == Some(0) {
                        Action::require(min == 0)
                    } else {
                        self.scanning(Scan::Greedy {
                            atom,
                            min,
                            max,
                            count: 0,
                            stop: at,
                        })
                    }
                } else {
                    Action::Repeat(id, 0)
                }
            }
            Node::Capture(number, body) => {
                self.then(Return::Capture(number, at))?;
                Action::Visit(body)
            }
            Node::Look {
                body,
                negative,
                behind,
            } => {
                self.choose(Action::require(negative))?;
                Action::Look(
                    body,
                    if behind {
                        Direction::Backward
                    } else {
                        Direction::Forward
                    },
                )
            }
            Node::Backref(number, flags) => self.reference(*group(scratch, number)?, flags)?,
            Node::NamedBackref(name, flags) => Action::Named(name, flags, 1),
            Node::Start(flags) => Action::require(
                at == 0
                    || (flags.multiline()
                        && Direction::Backward
                            .read(self.input, at, flags)
                            .is_some_and(|(cp, _)| line(cp))),
            ),
            Node::End(flags) => Action::require(
                at == self.input.len()
                    || (flags.multiline()
                        && Direction::Forward
                            .read(self.input, at, flags)
                            .is_some_and(|(cp, _)| line(cp))),
            ),
            Node::Boundary { negative, flags } => {
                let word_at = |dir: Direction| {
                    dir.read(self.input, at, flags)
                        .is_some_and(|(cp, _)| word(cp, flags))
                };
                let boundary = word_at(Direction::Backward) != word_at(Direction::Forward);
                Action::require(boundary != negative)
            }
            Node::Literal(..) | Node::Dot(_) => {
                let character = Character::atom(self.pattern, node).ok_or(Error::InvalidState)?;
                self.consume(character.flags(), |cp| character.matches(cp))
            }
            Node::Class(root, flags) => {
                let to = if self.pattern.may_contain_strings(root) {
                    let width = self.pattern.max_units(root).ok_or(Error::InvalidState)?;
                    direction.longest(self.input, at, width)
                } else if let Some((_, to)) = direction.read(self.input, at, flags) {
                    to
                } else {
                    return Ok(Action::Backtrack);
                };
                Action::Class(root, flags, to)
            }
        })
    }

    const fn scanning(&mut self, scan: Scan) -> Action {
        self.scan = Some(scan);
        Action::Scan
    }

    // Scans cannot backtrack or push a continuation midway through a
    // character. Keeping them here avoids enlarging every choice frame.
    fn scan<E>(&mut self) -> Result<Action, Error<E>> {
        match self.scan.take().ok_or(Error::InvalidState)? {
            Scan::Greedy {
                atom,
                min,
                max,
                mut count,
                mut stop,
            } => {
                let flags = atom.flags();
                if let Some((cp, to)) = self.state.direction.read(self.input, self.state.at, flags)
                    && atom.matches(cp)
                {
                    self.state.at = to;
                    count = count.checked_add(1).ok_or(Error::Overflow)?;
                    if count == min {
                        stop = to;
                    }
                    if Some(count) != max {
                        return Ok(self.scanning(Scan::Greedy {
                            atom,
                            min,
                            max,
                            count,
                            stop,
                        }));
                    }
                }
                if count < min {
                    return Ok(Action::Backtrack);
                }
                // One choice visits all legal ends, including across surrogate pairs.
                self.endpoints(flags, stop)
            }
            Scan::Reference { span, flags, at } => {
                let captured = self
                    .input
                    .get(span.start..span.end)
                    .ok_or(Error::InvalidState)?;
                let direction = self.state.direction;
                let (cp, to) = direction
                    .read(captured, at, flags)
                    .ok_or(Error::InvalidState)?;
                let next = self.consume(flags, |other| {
                    canonicalize(flags, cp) == canonicalize(flags, other)
                });
                if matches!(next, Action::Backtrack) || to == 0 || to == captured.len() {
                    return Ok(next);
                }
                Ok(self.scanning(Scan::Reference {
                    span,
                    flags,
                    at: to,
                }))
            }
            Scan::String { name, index, at } => {
                let letters = self.pattern.letters(name).ok_or(Error::InvalidState)?;
                let expected = letters
                    .get(index)
                    .and_then(jillclimb_regexp::Slot::letter)
                    .ok_or(Error::InvalidState)?;
                let candidate = self.candidate.ok_or(Error::InvalidState)?;
                let span = Span::between(self.state.at, candidate.to);
                let text = self
                    .input
                    .get(span.start..span.end)
                    .ok_or(Error::InvalidState)?;
                let flags = candidate.flags;
                let Some((cp, to)) = Direction::Forward.read(text, at, flags) else {
                    return Ok(Action::Truth(false));
                };
                if canonicalize(flags, cp) != canonicalize(flags, expected) {
                    return Ok(Action::Truth(false));
                }
                let index = index.checked_add(1).ok_or(Error::Overflow)?;
                if index == letters.len() {
                    return Ok(Action::Truth(to == text.len()));
                }
                Ok(self.scanning(Scan::String {
                    name,
                    index,
                    at: to,
                }))
            }
        }
    }

    fn endpoints<E>(&mut self, flags: Flags, stop: usize) -> Result<Action, Error<E>> {
        if self.state.at != stop {
            self.choose(Action::Shorten(flags, stop))?;
        }
        Ok(Action::Resume)
    }

    fn consume(&mut self, flags: Flags, test: impl FnOnce(u32) -> bool) -> Action {
        if let Some((cp, to)) = self.state.direction.read(self.input, self.state.at, flags)
            && test(cp)
        {
            self.state.at = to;
            Action::Resume
        } else {
            Action::Backtrack
        }
    }

    fn reference<E>(&mut self, span: Option<Span>, flags: Flags) -> Result<Action, Error<E>> {
        let Some(span) = span else {
            return Ok(Action::Resume);
        };
        let captured = self
            .input
            .get(span.start..span.end)
            .ok_or(Error::InvalidState)?;
        if captured.is_empty() {
            return Ok(Action::Resume);
        }
        let at = match self.state.direction {
            Direction::Forward => 0,
            Direction::Backward => captured.len(),
        };
        Ok(self.scanning(Scan::Reference { span, flags, at }))
    }

    // A /v class can denote strings (including the empty string). Test
    // membership on whole candidate spans, longest first. For a fixed
    // boundary this order agrees in code points and code units.
    fn test<E>(&mut self, id: Id) -> Result<Action, Error<E>> {
        let candidate = self.candidate.ok_or(Error::InvalidState)?;
        let span = Span::between(self.state.at, candidate.to);
        let text = self
            .input
            .get(span.start..span.end)
            .ok_or(Error::InvalidState)?;
        let flags = candidate.flags;
        let single = match Direction::Forward.read(text, 0, flags) {
            Some((cp, end)) if end == text.len() => Some(cp),
            _ => None,
        };
        let set = self.pattern.set(id).ok_or(Error::InvalidState)?;
        if let Some(cp) = single
            && let Some(character) = Character::member(set, flags)
        {
            return Ok(Action::Truth(character.matches(cp)));
        }
        let matched = match set {
            Set::Union(left, right) => return self.operand(left, Operation::Union(right)),
            Set::Intersection(left, right) => {
                return self.operand(left, Operation::Intersection(right));
            }
            Set::Difference(left, right) => {
                return self.operand(left, Operation::Difference(right));
            }
            Set::Not(child) => {
                if single.is_some() {
                    return self.operand(child, Operation::Not);
                }
                false
            }
            Set::Empty | Set::Digit | Set::Word | Set::Space | Set::Range(..) => false,
            Set::Property(property, negative) => {
                !negative && property.contains_sequence(text, flags.ignore_case())
            }
            Set::String(name) => {
                let letters = self.pattern.letters(name).ok_or(Error::InvalidState)?;
                if !letters.is_empty() {
                    return Ok(self.scanning(Scan::String {
                        name,
                        index: 0,
                        at: 0,
                    }));
                }
                text.is_empty()
            }
        };
        Ok(Action::Truth(matched))
    }

    fn operand<E>(&mut self, id: Id, op: Operation) -> Result<Action, Error<E>> {
        self.push(Entry::Set(op))?;
        Ok(Action::Test(id))
    }

    fn truth<E>(&mut self, scratch: &[Frame], value: bool) -> Result<Action, Error<E>> {
        let candidate = self.candidate.ok_or(Error::InvalidState)?;
        if self.height > candidate.base {
            self.height = index(self.height)?;
            let Entry::Set(op) = scratch.get(self.height).ok_or(Error::InvalidState)?.0 else {
                return Err(Error::InvalidState);
            };
            return Ok(match op {
                Operation::Not => Action::Truth(!value),
                Operation::Union(id) => {
                    if value {
                        Action::Truth(true)
                    } else {
                        Action::Test(id)
                    }
                }
                Operation::Intersection(id) => {
                    if value {
                        Action::Test(id)
                    } else {
                        Action::Truth(false)
                    }
                }
                Operation::Difference(id) => {
                    if value {
                        return self.operand(id, Operation::Not);
                    }
                    Action::Truth(false)
                }
            });
        }
        self.candidate = None;
        if self.pattern.may_contain_strings(candidate.id) && candidate.to != self.state.at {
            let (_, to) = self
                .state
                .direction
                .reverse()
                .read(self.input, candidate.to, candidate.flags)
                .ok_or(Error::InvalidState)?;
            let retry = Action::Class(candidate.id, candidate.flags, to);
            if !value {
                return Ok(retry);
            }
            self.choose(retry)?;
        }
        if value {
            self.state.at = candidate.to;
        }
        Ok(Action::require(value))
    }
}

/// Results refer to the scratch buffer only after a successful search.
#[derive(Debug)]
pub enum Outcome<'w> {
    Matched(Match<'w>),
    NoMatch,
    NeedSpace(usize),
}

#[derive(Debug)]
pub struct Match<'w> {
    whole: Range<usize>,
    groups: &'w [Frame],
}

impl Match<'_> {
    /// End the scratch borrow without copying any captures.
    pub const fn descriptor(self) -> MatchDescriptor {
        MatchDescriptor {
            whole: self.whole,
            count: self.groups.len(),
        }
    }

    /// Index zero is the whole match. Unmatched or absent groups return None.
    pub fn capture(&self, number: u32) -> Option<Range<usize>> {
        if number == 0 {
            return Some(self.whole.clone());
        }
        let slot = usize::try_from(number).ok()?.checked_sub(1)?;
        let Entry::Group(Some(span)) = self.groups.get(slot)?.0 else {
            return None;
        };
        Some(span.start..span.end)
    }
}

/// Bounds of a successful match. The capture groups remain in scratch.
pub struct MatchDescriptor {
    whole: Range<usize>,
    count: usize,
}

impl MatchDescriptor {
    /// Borrow the same undisturbed prefix from the completed search.
    /// A shorter frame buffer cannot represent this match.
    pub fn bind(self, frames: &[Frame]) -> Option<Match<'_>> {
        Some(Match {
            whole: self.whole,
            groups: frames.get(..self.count)?,
        })
    }
}

/// Opaque storage for a search. Contents are private and transient.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame(Entry);

// Group slots come first, followed by interleaved continuations, choices,
// their capture undo trail, and temporary frames for set membership.
#[derive(Clone, Copy, Debug, Default)]
enum Entry {
    #[default]
    Blank,
    Group(Option<Span>),
    Control(Return, usize),
    Choice(State),
    Undo(u32, Option<Span>),
    Set(Operation),
}

#[derive(Clone, Copy, Debug)]
struct State {
    action: Action,
    at: usize,
    direction: Direction,
    // One-based stack depths. Zero denotes the end of either chain.
    continuation: usize,
    choice: usize,
}

impl State {
    const fn new(at: usize) -> Self {
        Self {
            action: Action::Search,
            at,
            direction: Direction::Forward,
            continuation: 0,
            choice: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Search,
    Init,
    InitGroup(usize),
    Named(Id, Flags, u32),
    Scan,
    Visit(Id),
    Resume,
    Backtrack,
    Look(Id, Direction),
    Shorten(Flags, usize),
    Repeat(Id, u64),
    Enter(Id, u64),
    Clear(Id, u32, u32),
    Class(Id, Flags, usize),
    Test(Id),
    Truth(bool),
    Done,
}

impl Action {
    const fn require(matched: bool) -> Self {
        if matched {
            Self::Resume
        } else {
            Self::Backtrack
        }
    }
}

enum Scan {
    Greedy {
        atom: Character,
        min: u64,
        max: Option<u64>,
        count: u64,
        stop: usize,
    },
    Reference {
        span: Span,
        flags: Flags,
        at: usize,
    },
    String {
        name: Id,
        index: usize,
        at: usize,
    },
}

#[derive(Clone, Copy, Debug)]
enum Return {
    Visit(Id),
    Capture(u32, usize),
    Repeat(Id, u64, usize),
    Look(usize),
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    id: Id,
    flags: Flags,
    to: usize,
    base: usize,
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Union(Id),
    Intersection(Id),
    Difference(Id),
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
}

impl Span {
    fn between(first: usize, second: usize) -> Self {
        Self {
            start: first.min(second),
            end: first.max(second),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Direction {
    Forward,
    Backward,
}

impl Direction {
    const fn reverse(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
        }
    }

    fn read(self, input: &[u16], at: usize, flags: Flags) -> Option<(u32, usize)> {
        match self {
            Self::Forward if flags.full_unicode() => {
                let cp = CodePoint::at(input, at)?;
                Some((cp.value(), at.checked_add(cp.width())?))
            }
            Self::Backward if flags.full_unicode() => {
                let cp = CodePoint::before(input, at)?;
                Some((cp.value(), at.checked_sub(cp.width())?))
            }
            Self::Forward => Some((u32::from(*input.get(at)?), at.checked_add(1)?)),
            Self::Backward => {
                let to = at.checked_sub(1)?;
                Some((u32::from(*input.get(to)?), to))
            }
        }
    }

    fn longest(self, input: &[u16], at: usize, width: usize) -> usize {
        match self {
            Self::Forward => {
                let end = at.saturating_add(width).min(input.len());
                if splits_pair(input, end) {
                    end.saturating_sub(1)
                } else {
                    end
                }
            }
            Self::Backward => {
                let start = at.saturating_sub(width);
                if splits_pair(input, start) {
                    start.saturating_add(1)
                } else {
                    start
                }
            }
        }
    }
}

fn index<E>(depth: usize) -> Result<usize, Error<E>> {
    depth.checked_sub(1).ok_or(Error::InvalidState)
}

fn group<E>(scratch: &mut [Frame], number: u32) -> Result<&mut Option<Span>, Error<E>> {
    let at = index(usize::try_from(number).map_err(|_| Error::Overflow)?)?;
    let Entry::Group(span) = &mut scratch.get_mut(at).ok_or(Error::InvalidState)?.0 else {
        return Err(Error::InvalidState);
    };
    Ok(span)
}

fn splits_pair(input: &[u16], at: usize) -> bool {
    at.checked_sub(1)
        .and_then(|prev| CodePoint::at(input, prev))
        .is_some_and(|cp| cp.width() == 2)
}
