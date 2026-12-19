//! RegExp.prototype[Symbol.replace] with intrinsic execution and substitution.

#![no_std]

use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter, Render, Strings};
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_exec::{MatchFrame, MatchStack, RegExpAccess};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_index::{Modes, advance};
use jillclimb_regexp_instance::{LastIndex, PatternSource, fault};
use jillclimb_regexp_match::{Expansion, Match, Matcher, Outcome};
use jillclimb_substitution::{Piece, Reference, Template};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// A completed native substitution or a sequence waiting for guest calls.
pub enum Plan {
    Done(BuiltinStep),
    Matches(Sequence),
}

/// Capture the original pattern before guest code can recompile it. The
/// first callback publishes the final index and legacy match with its
/// arguments. Only the final match's start crosses the work reservation.
#[derive(Debug)]
pub struct Sequence {
    cursor: MatchCursor,
    commit: FirstCallback,
    subject: Value,
    callee: ObjectId,
}

impl Sequence {
    /// Consume the plan before starting callbacks. Unpacked cursor data
    /// cannot issue a second plan or substitute another input or function.
    pub const fn into_parts(self) -> (MatchCursor, Value, ObjectId, FirstCallback) {
        (self.cursor, self.subject, self.callee, self.commit)
    }
}

/// Replay position and fixed metadata retained by the VM continuation.
#[derive(Clone, Copy, Debug)]
pub struct MatchCursor {
    pub first: usize,
    pub count: NonZeroUsize,
    pub arguments: usize,
    matcher: PendingGetter<MatcherCapture>,
}

impl MatchCursor {
    /// A callback can recompile the matcher. Keep the original spelling
    /// while resolving its receiver only on the heap that issued the plan.
    pub fn capture<H>(&self, heap: &Heap<H>) -> Result<MatcherCapture, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.matcher.enter(heap)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MatcherCapture {
    pub object: ObjectId,
    pub source: StringId,
    pub flags: StringId,
    pub unicode: bool,
}

/// Only the first callback can publish the final match and index.
#[derive(Clone, Copy, Debug)]
pub struct FirstCallback {
    pub last_match: u32,
    pub update: Option<(PropertyKey, u32)>,
}

struct Instance {
    id: ObjectId,
    source: StringId,
    flags: StringId,
    last: LastIndex,
    first: usize,
    modes: Modes,
}

impl Instance {
    async fn replace<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &Arguments,
    ) -> Result<Plan, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let Self {
            id,
            source,
            flags,
            last,
            first,
            modes,
        } = self;
        let original = PatternSource::original(heap, source, flags)?;
        let mut history = None;
        let (batch, result, next) = {
            let mut slots = None;
            let prepared = pin!(original.reserve(host, budget, &mut slots)).await?;
            let (pattern, live) = pin!(prepared.parse_original(host))
                .await
                .map_err(Fault::widen)?;
            let update = modes.global || pattern.flags().global() || pattern.flags().sticky();
            if update && !last.writable() {
                drop(slots);
                budget.check(host)?;
                return Ok(Plan::Done(TYPE_ERROR));
            }
            let mut named = false;
            for i in 1..=pattern.captures() {
                live.charge_fuel(host, 1).await?;
                if pattern.name(i).is_some() {
                    named = true;
                    break;
                }
            }
            let replacement = Replacement {
                pattern,
                args,
                tracking: Tracking::receiver(heap, id, args.subject)?,
                named,
                modes,
                first,
            };
            let mut stack = MatchStack::new(host, live)?;
            let mut pass = replacement.start(heap.strings()?)?;
            let (frames, live) = stack.frames(host).map_err(Fault::widen)?;
            let mut progress = pin!(pass.run(host, live, frames, None, &mut history, None)).await?;
            let size = loop {
                match progress {
                    Progress::Grow(expansion) => {
                        let mut loan = pin!(stack.grow_search(host, expansion)).await?;
                        let (frames, live) = loan.frames(host).map_err(Fault::widen)?;
                        progress =
                            pin!(pass.run(host, live, frames, None, &mut history, None)).await?;
                    }
                    Progress::Done(size) => break size,
                }
            };
            if let Some(count) = NonZeroUsize::new(size.matches)
                && let Material::Function(callee) = args.material
            {
                let captures = usize::try_from(pattern.captures()).map_err(|_| Fault::Overflow)?;
                let arguments = captures
                    .checked_add(if named { 4 } else { 3 })
                    .ok_or(Fault::Overflow)?;
                let next = u32::try_from(size.next).map_err(|_| Fault::Overflow)?;
                let cursor = MatchCursor {
                    first,
                    count,
                    arguments,
                    matcher: heap.suspend_getter(MatcherCapture {
                        object: id,
                        source,
                        flags,
                        unicode: modes.unicode,
                    })?,
                };
                let commit = FirstCallback {
                    last_match: size.last_match,
                    update: update.then_some((last.key(), next)),
                };
                drop(stack);
                drop(slots);
                budget.check(host)?;
                return Ok(Plan::Matches(Sequence {
                    cursor,
                    commit,
                    subject: args.subject,
                    callee,
                }));
            }
            // A single string must fit the heap's u32 span. Executing
            // the regexp still updates lastIndex and the legacy captures.
            let fits = u32::try_from(size.len).is_ok();
            if fits && (size.matches != 0 || !matches!(args.subject, Value::String(_))) {
                pin!(heap.reserve(host, stack.budget(), 1, size.len)).await?;
            }
            let mut batch = heap.batch();
            let result = if fits && size.matches == 0 {
                BuiltinStep::Return(Value::String(args.input.intern(
                    host,
                    stack.budget(),
                    &mut batch,
                )?))
            } else {
                let (frames, live) = stack.frames(host).map_err(Fault::widen)?;
                let replay = Replay {
                    replacement: &replacement,
                    frames,
                    history: &mut history,
                    size,
                };
                if fits {
                    let text =
                        pin!(batch.create_string_async(host, live, size.len, replay)).await?;
                    BuiltinStep::Return(Value::String(text))
                } else {
                    pin!(replay.render(host, live, batch.strings()?, None)).await?;
                    BuiltinStep::Error(ErrorKind::Range)
                }
            };
            (batch, result, update.then_some(size.next))
        };
        // Releasing scratch can itself trigger cancellation.
        budget.check(host)?;
        let write = if let Some(next) = next {
            let next = u32::try_from(next).map_err(|_| Fault::Overflow)?;
            Some((id, last.key(), Value::Number(f64::from(next))))
        } else {
            None
        };
        batch.commit_regexp(host, budget, history.as_ref(), write, None)?;
        Ok(Plan::Done(result))
    }
}

struct Arguments {
    input: Text,
    subject: Value,
    material: Material,
}

impl Arguments {
    fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        subject: Value,
        replacement: Value,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(input) = Text::new(subject)? else {
            return Ok(None);
        };
        budget.charge(host, Resource::Fuel, 1)?;
        let material = if let Value::Object(function) = replacement
            && heap.kind(function)?.is_callable()
        {
            Material::Function(function)
        } else {
            let Some(text) = Text::new(replacement)? else {
                return Ok(None);
            };
            Material::Template(text)
        };
        Ok(Some(Self {
            input,
            subject,
            material,
        }))
    }
}

enum Material {
    Function(ObjectId),
    Template(Text),
}

struct Replacement<'a> {
    pattern: Pattern<'a>,
    args: &'a Arguments,
    tracking: Tracking,
    named: bool,
    modes: Modes,
    first: usize,
}

impl Replacement<'_> {
    fn start<'a, E>(&'a self, strings: Strings<'a>) -> Result<Pass<'a>, Fault<E>> {
        let input = self.args.input.units(strings)?;
        let template = match &self.args.material {
            Material::Template(text) => Some(text.units(strings)?),
            Material::Function(_) => None,
        };
        Ok(Pass {
            replacement: self,
            input,
            template,
            matcher: Matcher::new(self.pattern, input, self.first),
            end: 0,
            result: Size::default(),
        })
    }
}

struct Replay<'a> {
    replacement: &'a Replacement<'a>,
    frames: &'a mut [MatchFrame],
    history: &'a mut Option<History>,
    size: Size,
}

impl<H> Render<H> for Replay<'_>
where
    H: Host,
{
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let mut pass = self.replacement.start(strings)?;
        match pin!(pass.run(
            host,
            budget,
            self.frames,
            output,
            self.history,
            Some(self.size)
        ))
        .await?
        {
            Progress::Done(actual) if actual == self.size => Ok(actual.len),
            Progress::Done(_) => Err(Fault::InvalidState),
            Progress::Grow(_) => Err(Fault::Capacity),
        }
    }
}

// Native matches and primitive substitutions expose no intermediate objects,
// getters or callbacks. Keep only matcher scratch and the current captures.
// Carry the matcher across a request for more frames during measurement.
struct Pass<'a> {
    replacement: &'a Replacement<'a>,
    input: &'a [u16],
    template: Option<&'a [u16]>,
    matcher: Matcher<'a>,
    end: usize,
    result: Size,
}

impl Pass<'_> {
    async fn run<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        frames: &mut [MatchFrame],
        mut output: Option<&mut [u16]>,
        history: &mut Option<History>,
        expected: Option<Size>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: Host,
    {
        let replacement = self.replacement;
        let flags = replacement.pattern.flags();
        loop {
            let matched = match self
                .matcher
                .advance(frames, || budget.try_fuel(host).map_err(Stop::fault))
                .map_err(fault)?
            {
                None => {
                    budget.enter(host).await?;
                    continue;
                }
                Some(Outcome::NeedSpace(expansion)) => return Ok(Progress::Grow(expansion)),
                Some(Outcome::NoMatch) => {
                    self.result.next = 0;
                    break;
                }
                Some(Outcome::Matched(m)) => m,
            };
            self.result.matches = self.result.matches.checked_add(1).ok_or(Fault::Overflow)?;
            let whole = matched.whole();
            self.result.last_match = u32::try_from(whole.start).map_err(|_| Fault::Overflow)?;
            if expected.is_some_and(|size| self.result.matches == size.matches) {
                *history = replacement.tracking.matched(
                    host,
                    budget,
                    replacement.pattern.captures(),
                    &matched,
                )?;
            }
            if let Some(template) = self.template
                && whole.start >= self.end
            {
                pin!(self.emit(host, budget, &mut output, &matched, &whole, template)).await?;
                self.end = whole.end;
            }
            if flags.global() || flags.sticky() {
                self.result.next = whole.end;
            }
            if !replacement.modes.global {
                break;
            }
            if whole.is_empty() {
                self.result.next = advance(self.input, self.result.next, replacement.modes.unicode)
                    .ok_or(Fault::Overflow)?;
            }
            self.matcher = Matcher::new(replacement.pattern, self.input, self.result.next);
        }
        self.result
            .append(host, budget, &mut output, self.input.get(self.end..))
            .await?;
        Ok(Progress::Done(self.result))
    }

    async fn emit<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        output: &mut Option<&mut [u16]>,
        matched: &Match<'_>,
        whole: &Range<usize>,
        template: &[u16],
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let pattern = self.replacement.pattern;
        let count = usize::try_from(pattern.captures()).map_err(|_| Fault::Overflow)?;
        let mut scan = Template::new(count, self.replacement.named);
        self.result
            .append(host, budget, output, self.input.get(self.end..whole.start))
            .await?;
        while let Some(piece) = scan.next_funded(host, budget, template).await? {
            let text = match piece {
                Piece::Text(range) => template.get(range),
                Piece::Match => self.input.get(whole.clone()),
                Piece::Prefix => self.input.get(..whole.start),
                Piece::Suffix => self.input.get(whole.end..),
                Piece::Capture(Reference::Numbered(i)) => self.input.get(
                    matched
                        .capture(i.ordinal())
                        .map_err(|_| Fault::InvalidState)?
                        .unwrap_or(0..0),
                ),
                Piece::Capture(Reference::Named(range)) => {
                    let name = template.get(range).ok_or(Fault::InvalidState)?;
                    self.input
                        .get(named(host, budget, pattern, matched, name).await?)
                }
            };
            self.result.append(host, budget, output, text).await?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Size {
    matches: usize,
    last_match: u32,
    len: usize,
    next: usize,
}

impl Size {
    async fn append<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        output: &mut Option<&mut [u16]>,
        text: Option<&[u16]>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let text = text.ok_or(Fault::InvalidState)?;
        let end = self.len.checked_add(text.len()).ok_or(Fault::Overflow)?;
        if let Some(output) = output {
            let tail = output.get_mut(self.len..end).ok_or(Fault::Capacity)?;
            jillclimb_heap::copy_funded(host, budget, text, tail).await?;
        }
        self.len = end;
        Ok(())
    }
}

enum Progress {
    Grow(Expansion),
    Done(Size),
}

// Duplicate names in disjoint alternatives select the participating capture.
// Group identifiers contain Unicode scalar values. An unpaired surrogate in
// the template name cannot match any letter.
async fn named<H>(
    host: &H,
    budget: &mut Budget,
    pattern: Pattern<'_>,
    matched: &Match<'_>,
    name: &[u16],
) -> Result<Range<usize>, Fault<H::Error>>
where
    H: Host,
{
    'capture: for i in 1..=pattern.captures() {
        budget.charge_fuel(host, 1).await?;
        let (Some(range), Some(id)) = (
            matched.capture(i).map_err(|_| Fault::InvalidState)?,
            pattern.name(i),
        ) else {
            continue;
        };
        let mut chars = char::decode_utf16(name.iter().copied());
        for letter in pattern.letters(id).ok_or(Fault::InvalidState)? {
            budget.charge_fuel(host, 1).await?;
            let expected = letter.letter().ok_or(Fault::InvalidState)?;
            if !matches!(chars.next(), Some(Ok(c)) if u32::from(c) == expected) {
                continue 'capture;
            }
        }
        if chars.next().is_none() {
            return Ok(range);
        }
    }
    Ok(0..0)
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let Some(args) = Arguments::new(host, budget, heap, call.arg(0), call.arg(1))? else {
        return Ok(TYPE_ERROR);
    };
    let Some(observed) = jillclimb_regexp_get::native_flags(host, budget, heap, id)? else {
        return Ok(TYPE_ERROR);
    };
    let modes = Modes::scan(host, budget, observed.units()?)?;
    if !matches!(heap.kind(id)?, ObjectKind::RegExp { .. }) {
        if modes.global && !pin!(jillclimb_regexp_instance::reset(host, budget, heap, id)).await? {
            return Ok(TYPE_ERROR);
        }
        jillclimb_regexp_exec::native_exec(host, budget, heap, id)?;
        return Ok(TYPE_ERROR);
    }
    match pin!(native(host, budget, heap, id, &args, modes)).await? {
        Some(Plan::Done(step)) => Ok(step),
        Some(Plan::Matches(_)) | None => Err(Fault::Unsupported),
    }
}

/// Use already converted operands and observable flags exactly once. A
/// custom exec or observable lastIndex conversion requires guest steps.
pub async fn with_modes<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    subject: Value,
    replacement: Value,
    modes: Modes,
) -> Result<Option<Plan>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let Some(args) = Arguments::new(host, budget, heap, subject, replacement)? else {
        return Ok(Some(Plan::Done(TYPE_ERROR)));
    };
    pin!(native(host, budget, heap, id, &args, modes)).await
}

async fn native<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    args: &Arguments,
    modes: Modes,
) -> Result<Option<Plan>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let ObjectKind::RegExp { source, flags, .. } = heap.kind(id)? else {
        return Ok(None);
    };
    let last = LastIndex::get(host, budget, heap, id)?;
    if modes.global && !last.writable() {
        return Ok(Some(Plan::Done(TYPE_ERROR)));
    }
    match jillclimb_regexp_exec::native_exec(host, budget, heap, id) {
        Ok(()) => {}
        Err(Fault::Unsupported) => return Ok(None),
        Err(error) => return Err(error),
    }
    let first = if modes.global {
        0
    } else if matches!(last.value, Value::Object(_)) {
        return Ok(None);
    } else if let Some(length) = last.length(host, budget, heap)? {
        length
    } else {
        return Ok(Some(Plan::Done(TYPE_ERROR)));
    };
    let instance = Instance {
        id,
        source,
        flags,
        last,
        first,
        modes,
    };
    Ok(Some(
        pin!(instance.replace(host, budget, heap, args)).await?,
    ))
}
