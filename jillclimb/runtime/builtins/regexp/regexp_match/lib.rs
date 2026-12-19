//! ECMA-262 pattern matching with explicit continuations and backtracking.

#![no_std]

use core::num::NonZeroUsize;
use core::ops::Range;

use jillclimb_regexp::{
    CaptureNumber, Error, Flags, NameId, Node, NodeId, Pattern, Repeat, RepeatId, Set, SetId,
    StringId,
};
use jillclimb_regexp_character::{Character, canonicalize, line, word};
use jillclimb_utf16::CodePoint;

/// Meter each transition and resume on fresh credit without returning scratch.
pub trait Work<B: ?Sized> {
    type Error;
    fn step(&self, budget: &mut B) -> Result<bool, Self::Error>;
    fn refill(&self, budget: &mut B) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// One search on an immutable pattern and subject. Indices count UTF-16 units.
pub struct Matcher<'a> {
    pattern: Pattern<'a>,
    input: &'a [u16],
    start: usize,
    anchored: Option<bool>,
    state: State,
    height: usize,
    pending: Option<Entry>,
    action: Action<'a>,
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
            action: Action::Search,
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
            self.action = Action::Done;
        }
        result
    }

    fn drive<'w, E>(
        &mut self,
        scratch: &'w mut [Frame],
        step: &mut impl FnMut() -> Result<bool, E>,
    ) -> Result<Option<Outcome<'w>>, Error<E>> {
        if matches!(self.action, Action::Done) {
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
            if matches!(self.action, Action::Search) {
                if !step().map_err(Error::Work)? {
                    return Ok(None);
                }
                self.action = Action::Init;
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
        // Keep the active transition local. Only a fuel or storage wait
        // needs to publish the full scan cursor back to the matcher.
        let mut action = core::mem::replace(&mut self.action, Action::Done);
        let paused = loop {
            if self.height > scratch.len() {
                break Some(Outcome::NeedSpace(Expansion {
                    need: self.height,
                    start: scratch.as_ptr().addr(),
                    len: scratch.len(),
                }));
            }
            if let Some(entry) = self.pending.take() {
                *scratch
                    .get_mut(index(self.height)?)
                    .ok_or(Error::InvalidState)? = Frame(entry);
            }
            if !step().map_err(Error::Work)? {
                break None;
            }
            action = match action {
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
                    *scratch.get_mut(i).ok_or(Error::InvalidState)? = Frame(Entry::Group(i, None));
                    if i == 0 {
                        Action::Visit(self.pattern.root())
                    } else {
                        Action::InitGroup(i)
                    }
                }
                Action::Visit(id) => self.visit(id, scratch)?,
                Action::Named(name, flags, number) => {
                    if self.pattern.name(number.get()) == Some(name)
                        && let Some(span) = *group(scratch, number)?
                    {
                        self.reference(Some(span), flags)?
                    } else if number.get() < self.pattern.captures() {
                        Action::Named(name, flags, number.next().ok_or(Error::Overflow)?)
                    } else {
                        Action::Resume
                    }
                }
                Action::Scan(scan) => self.scan(scan)?,
                Action::Resume => {
                    let Some(next) = self.state.continuation else {
                        return Ok(Some(Outcome::Matched(Match {
                            whole: self.start..self.state.at,
                            groups: scratch.get(..count).ok_or(Error::InvalidState)?,
                        })));
                    };
                    self.resume(next, scratch)?
                }
                Action::Backtrack => {
                    if let Some(choice) = self.state.choice {
                        self.backtrack(choice, scratch)?
                    } else {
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
                }
                Action::Look(checkpoint, body, direction) => {
                    self.then(Return::Look(checkpoint))?;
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
                Action::Repeat(active, count) => self.repeat(active, count)?,
                Action::Enter(active, count) => self.enter(active, count)?,
                Action::Clear(body, first, end) => {
                    self.save(scratch, first, None)?;
                    let next = first.next().ok_or(Error::Overflow)?;
                    if next < end {
                        Action::Clear(body, next, end)
                    } else {
                        Action::Visit(body)
                    }
                }
                Action::Class(id, flags, to) => {
                    let candidate = Candidate {
                        id,
                        flags,
                        to,
                        base: self.height,
                    };
                    Action::Test(candidate, id)
                }
                Action::Test(candidate, id) => self.test(candidate, id)?,
                Action::Truth(candidate, value) => self.truth(candidate, scratch, value)?,
                Action::Done => return Err(Error::InvalidState),
            };
        };
        self.action = action;
        Ok(paused)
    }

    // Each transition appends at most one frame. Deferring the write lets a
    // suspended search resume without replaying or charging a transition twice.
    fn push<E>(&mut self, entry: Entry) -> Result<NonZeroUsize, Error<E>> {
        if self.pending.is_some() {
            return Err(Error::InvalidState);
        }
        let depth = NonZeroUsize::MIN
            .checked_add(self.height)
            .ok_or(Error::Overflow)?;
        self.height = depth.get();
        self.pending = Some(entry);
        Ok(depth)
    }

    fn then<E>(&mut self, action: Return) -> Result<(), Error<E>> {
        let depth = self.push(Entry::Control(action, self.state.continuation))?;
        self.state.continuation = Some(Continuation(depth));
        Ok(())
    }

    fn choose<E>(&mut self, retry: Retry) -> Result<Choice, Error<E>> {
        let choice = Choice(self.push(Entry::Choice(self.state, retry))?);
        self.state.choice = Some(choice);
        Ok(choice)
    }

    fn save<E>(
        &mut self,
        scratch: &mut [Frame],
        number: CaptureNumber,
        value: Option<Span>,
    ) -> Result<(), Error<E>> {
        let slot = group(scratch, number)?;
        if self.state.choice.is_some() && *slot != value {
            self.push(Entry::Undo(number, *slot))?;
        }
        *slot = value;
        Ok(())
    }

    fn backtrack<E>(
        &mut self,
        choice: Choice,
        scratch: &mut [Frame],
    ) -> Result<Action<'a>, Error<E>> {
        let depth = self.height;
        self.height = index(depth)?;
        let entry = scratch.get(self.height).ok_or(Error::InvalidState)?.0;
        if depth == choice.0.get() {
            let Entry::Choice(saved, retry) = entry else {
                return Err(Error::InvalidState);
            };
            self.state = saved;
            return retry.action(self.pattern);
        }
        if let Entry::Undo(number, old) = entry {
            *group(scratch, number)? = old;
        }
        Ok(Action::Backtrack)
    }

    fn resume<E>(
        &mut self,
        next: Continuation,
        scratch: &mut [Frame],
    ) -> Result<Action<'a>, Error<E>> {
        let depth = next.0.get();
        let at = depth.saturating_sub(1);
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
                let active = ActiveRepeat::load(self.pattern, id)?;
                // RepeatMatcher rejects a zero-width optional iteration and
                // can still try a different path through the same atom.
                if count >= active.spec.min && self.state.at == begin {
                    return Ok(Action::Backtrack);
                }
                let next = count.checked_add(1).ok_or(Error::Overflow)?;
                Ok(Action::Repeat(active, next))
            }
            Return::Look(checkpoint) => {
                let at = checkpoint.0.get().saturating_sub(1);
                let Entry::Choice(outer, Retry::Assertion { negative }) =
                    scratch.get(at).ok_or(Error::InvalidState)?.0
                else {
                    return Err(Error::InvalidState);
                };
                // A successful assertion is atomic. Discard its alternatives,
                // retaining the undo trail if an outer choice might need it.
                self.state = outer;
                if outer.choice.is_none() {
                    self.height = at;
                }
                Ok(Action::require(!negative))
            }
        }
    }

    fn repeat<E>(&mut self, active: ActiveRepeat<'a>, count: u64) -> Result<Action<'a>, Error<E>> {
        let &Repeat { min, max, lazy, .. } = active.spec;
        // The parser uses u64::MAX for larger decimal repetition bounds.
        if count == u64::MAX {
            return Err(Error::Overflow);
        }
        if Some(count) == max {
            return Ok(Action::Resume);
        }
        let enter = Action::Enter(active, count);
        if count < min {
            return Ok(enter);
        }
        if lazy {
            self.choose(Retry::Enter(active.id, count))?;
            Ok(Action::Resume)
        } else {
            self.choose(Retry::Resume)?;
            Ok(enter)
        }
    }

    fn enter<E>(&mut self, active: ActiveRepeat<'a>, count: u64) -> Result<Action<'a>, Error<E>> {
        let &Repeat {
            body, first, end, ..
        } = active.spec;
        self.then(Return::Repeat(active.id, count, self.state.at))?;
        Ok(if first < end {
            Action::Clear(body, first, end)
        } else {
            Action::Visit(body)
        })
    }

    fn visit<E>(&mut self, id: NodeId, scratch: &mut [Frame]) -> Result<Action<'a>, Error<E>> {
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
                self.choose(Retry::Visit(right))?;
                Action::Visit(left)
            }
            Node::Repeat(id) => {
                let active = ActiveRepeat::load(self.pattern, id)?;
                let &Repeat {
                    body,
                    min,
                    max,
                    lazy,
                    first,
                    end,
                } = active.spec;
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
                        Action::Scan(Scan::Greedy {
                            atom,
                            min,
                            max,
                            count: 0,
                            stop: at,
                        })
                    }
                } else {
                    Action::Repeat(active, 0)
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
                let checkpoint = self.choose(Retry::Assertion { negative })?;
                Action::Look(
                    checkpoint,
                    body,
                    if behind {
                        Direction::Backward
                    } else {
                        Direction::Forward
                    },
                )
            }
            Node::Backref(number, flags) => self.reference(*group(scratch, number)?, flags)?,
            Node::NamedBackref(name, flags) => Action::Named(name, flags, CaptureNumber::FIRST),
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

    fn scan<E>(&mut self, scan: Scan) -> Result<Action<'a>, Error<E>> {
        match scan {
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
                        return Ok(Action::Scan(Scan::Greedy {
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
                Ok(Action::Scan(Scan::Reference {
                    span,
                    flags,
                    at: to,
                }))
            }
            Scan::String {
                candidate,
                name,
                index,
                at,
            } => {
                let letters = self.pattern.string(name).ok_or(Error::InvalidState)?;
                let expected = letters
                    .get(index)
                    .and_then(jillclimb_regexp::Slot::letter)
                    .ok_or(Error::InvalidState)?;
                let span = Span::between(self.state.at, candidate.to);
                let text = self
                    .input
                    .get(span.start..span.end)
                    .ok_or(Error::InvalidState)?;
                let flags = candidate.flags;
                let Some((cp, to)) = Direction::Forward.read(text, at, flags) else {
                    return Ok(Action::Truth(candidate, false));
                };
                if canonicalize(flags, cp) != canonicalize(flags, expected) {
                    return Ok(Action::Truth(candidate, false));
                }
                let index = index.checked_add(1).ok_or(Error::Overflow)?;
                if index == letters.len() {
                    return Ok(Action::Truth(candidate, to == text.len()));
                }
                Ok(Action::Scan(Scan::String {
                    candidate,
                    name,
                    index,
                    at: to,
                }))
            }
        }
    }

    fn endpoints<E>(&mut self, flags: Flags, stop: usize) -> Result<Action<'a>, Error<E>> {
        if self.state.at != stop {
            self.choose(Retry::Shorten(flags, stop))?;
        }
        Ok(Action::Resume)
    }

    fn consume(&mut self, flags: Flags, test: impl FnOnce(u32) -> bool) -> Action<'a> {
        if let Some((cp, to)) = self.state.direction.read(self.input, self.state.at, flags)
            && test(cp)
        {
            self.state.at = to;
            Action::Resume
        } else {
            Action::Backtrack
        }
    }

    fn reference<E>(&self, span: Option<Span>, flags: Flags) -> Result<Action<'a>, Error<E>> {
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
        Ok(Action::Scan(Scan::Reference { span, flags, at }))
    }

    // A /v class can denote strings (including the empty string). Test
    // membership on whole candidate spans, longest first. For a fixed
    // boundary this order agrees in code points and code units.
    fn test<E>(&mut self, candidate: Candidate, id: SetId) -> Result<Action<'a>, Error<E>> {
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
            return Ok(Action::Truth(candidate, character.matches(cp)));
        }
        let matched = match set {
            Set::Union(left, right) => {
                return self.operand(candidate, left, Operation::Union(right));
            }
            Set::Intersection(left, right) => {
                return self.operand(candidate, left, Operation::Intersection(right));
            }
            Set::Difference(left, right) => {
                return self.operand(candidate, left, Operation::Difference(right));
            }
            Set::Not(child) => {
                if single.is_some() {
                    return self.operand(candidate, child, Operation::Not);
                }
                false
            }
            Set::Empty | Set::Digit | Set::Word | Set::Space | Set::Range(..) => false,
            Set::Property(property, negative) => {
                !negative && property.contains_sequence(text, flags.ignore_case())
            }
            Set::String(name) => {
                let letters = self.pattern.string(name).ok_or(Error::InvalidState)?;
                if !letters.is_empty() {
                    return Ok(Action::Scan(Scan::String {
                        candidate,
                        name,
                        index: 0,
                        at: 0,
                    }));
                }
                text.is_empty()
            }
        };
        Ok(Action::Truth(candidate, matched))
    }

    fn operand<E>(
        &mut self,
        candidate: Candidate,
        id: SetId,
        op: Operation,
    ) -> Result<Action<'a>, Error<E>> {
        self.push(Entry::Set(op))?;
        Ok(Action::Test(candidate, id))
    }

    fn truth<E>(
        &mut self,
        candidate: Candidate,
        scratch: &[Frame],
        value: bool,
    ) -> Result<Action<'a>, Error<E>> {
        if self.height > candidate.base {
            self.height = index(self.height)?;
            let Entry::Set(op) = scratch.get(self.height).ok_or(Error::InvalidState)?.0 else {
                return Err(Error::InvalidState);
            };
            return Ok(match op {
                Operation::Not => Action::Truth(candidate, !value),
                Operation::Union(id) => {
                    if value {
                        Action::Truth(candidate, true)
                    } else {
                        Action::Test(candidate, id)
                    }
                }
                Operation::Intersection(id) => {
                    if value {
                        Action::Test(candidate, id)
                    } else {
                        Action::Truth(candidate, false)
                    }
                }
                Operation::Difference(id) => {
                    if value {
                        return self.operand(candidate, id, Operation::Not);
                    }
                    Action::Truth(candidate, false)
                }
            });
        }
        if self.pattern.may_contain_strings(candidate.id) && candidate.to != self.state.at {
            let (_, to) = self
                .state
                .direction
                .reverse()
                .read(self.input, candidate.to, candidate.flags)
                .ok_or(Error::InvalidState)?;
            let retry = Retry::Class(candidate.id, candidate.flags, to);
            if !value {
                return retry.action(self.pattern);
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
    NeedSpace(Expansion),
}

#[derive(Debug)]
pub struct Match<'w> {
    whole: Range<usize>,
    groups: &'w [Frame],
}

impl Match<'_> {
    pub const fn whole(&self) -> Range<usize> {
        self.whole.start..self.whole.end
    }

    /// A missing or unmatched group is distinct from a damaged capture row.
    pub fn capture(&self, number: u32) -> Result<Option<Range<usize>>, InvalidCapture> {
        let Some(number) = CaptureNumber::new(number) else {
            return Ok(Some(self.whole()));
        };
        let slot = number.index().ok_or(InvalidCapture)?;
        let Some(frame) = self.groups.get(slot) else {
            return Ok(None);
        };
        let Entry::Group(at, span) = frame.0 else {
            return Err(InvalidCapture);
        };
        if at != slot {
            return Err(InvalidCapture);
        }
        Ok(span.map(|span| span.start..span.end))
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct InvalidCapture;

/// Pausing returns exclusive access to the search storage. Completion
/// instead lends the captures while keeping the storage borrowed.
pub enum Progress<'w, S, B: ?Sized> {
    NeedSpace(S, Expansion),
    NoMatch(S),
    Matched(Match<'w>, &'w mut B),
}

/// A growing search must continue from the scratch it just wrote.
/// Store the address for comparison only. No pointer survives the wait.
pub struct Expansion {
    need: usize,
    start: usize,
    len: usize,
}

impl Expansion {
    /// Reject an unrelated stack extent before spending credit for a copy.
    pub const fn need(&self, previous: usize) -> Option<usize> {
        if previous == self.len {
            Some(self.need)
        } else {
            None
        }
    }

    pub fn source(self, frames: &[Frame]) -> Option<&[Frame]> {
        (frames.len() == self.len && (frames.is_empty() || frames.as_ptr().addr() == self.start))
            .then_some(frames)
    }
}

impl core::fmt::Debug for Expansion {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Expansion { .. }")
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
    Group(usize, Option<Span>),
    Control(Return, Option<Continuation>),
    Choice(State, Retry),
    Undo(CaptureNumber, Option<Span>),
    Set(Operation),
}

#[derive(Clone, Copy, Debug)]
struct State {
    at: usize,
    direction: Direction,
    continuation: Option<Continuation>,
    choice: Option<Choice>,
}

impl State {
    const fn new(at: usize) -> Self {
        Self {
            at,
            direction: Direction::Forward,
            continuation: None,
            choice: None,
        }
    }
}

// One-based depths distinguish the two chains sharing the scratch buffer.
#[derive(Clone, Copy, Debug)]
struct Continuation(NonZeroUsize);

#[derive(Clone, Copy, Debug)]
struct Choice(NonZeroUsize);

// Only these transitions may be stored on the backtracking stack. Scans
// and intermediate class tests cannot be retried and need no frame space.
#[derive(Clone, Copy, Debug)]
enum Retry {
    Visit(NodeId),
    Resume,
    Assertion { negative: bool },
    Shorten(Flags, usize),
    Enter(RepeatId, u64),
    Class(SetId, Flags, usize),
}

impl Retry {
    fn action<E>(self, pattern: Pattern<'_>) -> Result<Action<'_>, Error<E>> {
        Ok(match self {
            Self::Visit(id) => Action::Visit(id),
            Self::Resume => Action::Resume,
            Self::Assertion { negative } => Action::require(negative),
            Self::Shorten(flags, stop) => Action::Shorten(flags, stop),
            Self::Enter(id, count) => Action::Enter(ActiveRepeat::load(pattern, id)?, count),
            Self::Class(id, flags, to) => Action::Class(id, flags, to),
        })
    }
}

#[derive(Clone, Copy)]
enum Action<'a> {
    Search,
    Init,
    InitGroup(usize),
    Named(NameId, Flags, CaptureNumber),
    Scan(Scan),
    Visit(NodeId),
    Resume,
    Backtrack,
    Look(Choice, NodeId, Direction),
    Shorten(Flags, usize),
    Repeat(ActiveRepeat<'a>, u64),
    Enter(ActiveRepeat<'a>, u64),
    Clear(NodeId, CaptureNumber, CaptureNumber),
    Class(SetId, Flags, usize),
    Test(Candidate, SetId),
    Truth(Candidate, bool),
    Done,
}

impl Action<'_> {
    const fn require(matched: bool) -> Self {
        if matched {
            Self::Resume
        } else {
            Self::Backtrack
        }
    }
}

// Only IDs travel through the host's scratch frames. Once loaded, the
// repetition bounds remain borrowed across fuel and storage waits.
#[derive(Clone, Copy)]
struct ActiveRepeat<'a> {
    id: RepeatId,
    spec: &'a Repeat,
}

impl<'a> ActiveRepeat<'a> {
    fn load<E>(pattern: Pattern<'a>, id: RepeatId) -> Result<Self, Error<E>> {
        let spec = pattern.repeat(id).ok_or(Error::InvalidState)?;
        Ok(Self { id, spec })
    }
}

#[derive(Clone, Copy)]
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
        candidate: Candidate,
        name: StringId,
        index: usize,
        at: usize,
    },
}

#[derive(Clone, Copy, Debug)]
enum Return {
    Visit(NodeId),
    Capture(CaptureNumber, usize),
    Repeat(RepeatId, u64, usize),
    Look(Choice),
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    id: SetId,
    flags: Flags,
    to: usize,
    base: usize,
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Union(SetId),
    Intersection(SetId),
    Difference(SetId),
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

/// Reborrow captures only within the step that produced them. A provider
/// may lend an equally long, unrelated prefix even without suspension.
pub async fn advance_in<'w, S, B, E>(
    matcher: &mut Matcher<'_>,
    mut storage: S,
    lend: impl FnOnce(&mut S) -> Result<(&mut [Frame], &mut B), E>,
    work: impl Work<B, Error = E>,
    read: impl FnOnce(S) -> Result<(&'w [Frame], &'w mut B), E>,
) -> Result<Progress<'w, S, B>, Error<E>>
where
    B: 'w + ?Sized,
{
    let (scratch, budget) = lend(&mut storage).map_err(Error::Work)?;
    let (whole, count, start) = loop {
        match matcher.advance(scratch, || work.step(budget))? {
            None => work.refill(budget).await.map_err(Error::Work)?,
            Some(Outcome::NeedSpace(expansion)) => {
                return Ok(Progress::NeedSpace(storage, expansion));
            }
            Some(Outcome::NoMatch) => return Ok(Progress::NoMatch(storage)),
            Some(Outcome::Matched(found)) => {
                break (found.whole, found.groups.len(), found.groups.as_ptr());
            }
        }
    };
    let (frames, budget) = read(storage).map_err(Error::Work)?;
    let groups = frames.get(..count).ok_or(Error::Capacity)?;
    if !groups.is_empty() && start != groups.as_ptr() {
        return Err(Error::InvalidState);
    }
    Ok(Progress::Matched(Match { whole, groups }, budget))
}

fn index<E>(depth: usize) -> Result<usize, Error<E>> {
    depth.checked_sub(1).ok_or(Error::InvalidState)
}

fn group<E>(scratch: &mut [Frame], number: CaptureNumber) -> Result<&mut Option<Span>, Error<E>> {
    let at = number.index().ok_or(Error::Overflow)?;
    let Entry::Group(issued, span) = &mut scratch.get_mut(at).ok_or(Error::InvalidState)?.0 else {
        return Err(Error::InvalidState);
    };
    if *issued != at {
        return Err(Error::InvalidState);
    }
    Ok(span)
}

fn splits_pair(input: &[u16], at: usize) -> bool {
    at.checked_sub(1)
        .and_then(|prev| CodePoint::at(input, prev))
        .is_some_and(|cp| cp.width() == 2)
}
