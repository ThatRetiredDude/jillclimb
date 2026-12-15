//! Native regular expression match, search and iteration protocols.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::RegExpMethod;
use jillclimb_policy::{Budget, Fault, Host, Reservation};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_exec::{Match, MatchStack, RegExpAccess, native_exec};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_index::{Modes, advance};
use jillclimb_regexp_instance::{LastIndex, PatternSource, read, reset};
use jillclimb_regexp_result::List;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const ZERO: Value = Value::Number(0.0);

/// The two protocols that share the subject conversion continuation.
#[derive(Clone, Copy, Debug)]
pub enum TextProtocol {
    Search,
    MatchAll,
}

impl TextProtocol {
    pub const fn from_method(method: RegExpMethod) -> Option<Self> {
        if matches!(method, RegExpMethod::Search) {
            Some(Self::Search)
        } else if matches!(method, RegExpMethod::MatchAll) {
            Some(Self::MatchAll)
        } else {
            None
        }
    }

    pub const fn method(self) -> RegExpMethod {
        match self {
            Self::Search => RegExpMethod::Search,
            Self::MatchAll => RegExpMethod::MatchAll,
        }
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Collect { unicode: bool },
    Search,
}

impl Operation {
    /// Native matching cannot call the guest. Keep intermediate index writes
    /// local, including search's temporary +0 and restoration of the old value.
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        receiver: ObjectId,
        input: Value,
        mut size: List,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let ObjectKind::RegExp { source, flags, .. } = heap.kind(receiver)? else {
            let write = match self {
                Self::Collect { .. } => true,
                Self::Search => !read(host, budget, heap, receiver, &b"lastIndex".map(u16::from))?
                    .same_value(ZERO),
            };
            if write && !pin!(reset(host, budget, heap, receiver)).await? {
                return Ok(TYPE_ERROR);
            }
            native_exec(host, budget, heap, receiver)?;
            return Ok(TYPE_ERROR);
        };
        let last = LastIndex::get(host, budget, heap, receiver)?;
        if !last.writable && (matches!(self, Self::Collect { .. }) || !last.value.same_value(ZERO))
        {
            return Ok(TYPE_ERROR);
        }
        native_exec(host, budget, heap, receiver)?;
        let original = PatternSource::original(heap, source, flags)?;
        let (original, mut slots, mut guard) = pin!(original.reserve(host, budget)).await?;
        let pattern = match pin!(original.parse_original(host, &mut guard, slots.as_mut())).await {
            Ok(pattern) => pattern,
            Err(error) => return Err(error.widen()),
        };
        let mut stack = MatchStack::empty();
        let mut scan = Scan {
            pattern,
            tracking: Tracking::receiver(heap, receiver, input)?,
            history: None,
            unicode: matches!(self, Self::Collect { unicode: true }),
        };
        let result = if matches!(self, Self::Search) {
            let found =
                pin!(stack.run(host, &mut guard, size.subject(heap)?, scan.pattern, 0)).await?;
            // A native g or y exec writes lastIndex on a miss as well as a hit.
            if !last.writable && (scan.pattern.flags().global() || scan.pattern.flags().sticky()) {
                Outcome::ReadOnly
            } else {
                let position = scan.position(host, &mut guard, found)?;
                Outcome::Position(heap, position)
            }
        } else {
            pin!(scan.collect(host, &mut guard, heap, &mut stack, &mut size, 0)).await?;
            if size.length() == 0 {
                Outcome::Empty(heap)
            } else {
                pin!(size.reserve(host, &mut guard, heap)).await?;
                let mut batch = heap.batch();
                let (mut writer, array) = size.write(host, &mut guard, &mut batch)?;
                pin!(scan.collect(
                    host,
                    &mut guard,
                    &mut batch,
                    &mut stack,
                    &mut writer,
                    size.length(),
                ))
                .await?;
                if size.length() != writer.length() {
                    return Err(Fault::InvalidState);
                }
                Outcome::Array(batch, array)
            }
        };
        let history = scan.history;
        // Releasing host buffers can signal cancellation. Every outcome
        // checks the budget after release and before publishing effects.
        drop(stack);
        drop(slots);
        drop(guard);
        result.publish(host, budget, receiver, &last, history.as_ref())
    }
}

/// Keep staged matches private until the scratch buffers are released.
enum Outcome<'h, H>
where
    H: HeapHost,
{
    Position(&'h mut Heap<H>, f64),
    Array(Batch<'h, H>, ObjectId),
    Empty(&'h mut Heap<H>),
    ReadOnly,
}

impl<H> Outcome<'_, H>
where
    H: HeapHost,
{
    fn publish(
        self,
        host: &H,
        budget: &mut Budget,
        receiver: ObjectId,
        last: &LastIndex,
        history: Option<&History>,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let (batch, value, write) = match self {
            Self::Position(heap, position) => (heap.batch(), Value::Number(position), None),
            Self::Array(batch, array) => (
                batch,
                Value::Object(array),
                Some((receiver, last.key, ZERO)),
            ),
            Self::Empty(heap) => {
                if !last.set(host, budget, heap, receiver, ZERO)? {
                    return Ok(TYPE_ERROR);
                }
                return Ok(BuiltinStep::Return(Value::Null));
            }
            Self::ReadOnly => {
                budget.check(host)?;
                return Ok(TYPE_ERROR);
            }
        };
        batch.commit_regexp(host, budget, history, write, None)?;
        Ok(BuiltinStep::Return(value))
    }
}

struct Scan<'a> {
    unicode: bool,
    pattern: Pattern<'a>,
    tracking: Tracking,
    history: Option<History>,
}

impl Scan<'_> {
    /// Hold only the history of the final successful match until publication.
    fn remember<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        found: &Match<'_>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.history = self
            .tracking
            .matched(host, budget, self.pattern.captures(), found)?;
        Ok(())
    }

    fn position<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        found: Option<Match<'_>>,
    ) -> Result<f64, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(found) = found else {
            return Ok(-1.0);
        };
        let index = found.capture(0).ok_or(Fault::InvalidState)?.start;
        self.remember(host, budget, &found)?;
        Ok(f64::from(
            u32::try_from(index).map_err(|_| Fault::Overflow)?,
        ))
    }

    /// Observable flags decide how to advance after an empty match.
    /// Native matching itself uses only the internal flags.
    async fn collect<H>(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        heap: &mut Heap<H>,
        stack: &mut MatchStack<H::MatchBuffer>,
        list: &mut List,
        total: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let mut index = 0;
        loop {
            let Some(matched) =
                pin!(stack.run(host, guard, list.subject(heap)?, self.pattern, index,)).await?
            else {
                return Ok(());
            };
            let whole = matched.capture(0).ok_or(Fault::InvalidState)?;
            if self.pattern.flags().global() || self.pattern.flags().sticky() {
                index = whole.end;
            }
            if whole.is_empty() {
                index = advance(list.subject(heap)?, index, self.unicode).ok_or(Fault::Overflow)?;
            }
            list.push(host, guard, heap, Some(whole))?;
            if list.length() == total {
                self.remember(host, guard, &matched)?;
            }
        }
    }
}

/// Try a native global match with the flags already observed by the caller.
/// Only branded patterns can skip the visible index reset before looking up
/// exec. Unsupported calls have no effects and can resume dynamically.
pub async fn collect<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    input: Value,
    unicode: bool,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    if !matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
        return Err(Fault::Unsupported);
    }
    let subject = List::primitive(input)?.ok_or(Fault::InvalidState)?;
    let operation = Operation::Collect { unicode };
    pin!(operation.run(host, budget, heap, receiver, input, subject)).await
}

/// Reject before converting the subject or consulting any guest property.
pub async fn primitive_receiver<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let detail = match TextProtocol::from_method(method) {
        Some(TextProtocol::Search) => {
            "RegExp.prototype[Symbol.search] method called on incompatible value"
        }
        Some(TextProtocol::MatchAll) => {
            "RegExp.prototype[Symbol.matchAll] method called on incompatible value"
        }
        None => return Ok(TYPE_ERROR),
    };
    let error = pin!(Diagnostic::Type(detail).create(host, budget, heap)).await?;
    Ok(BuiltinStep::Throw(Value::Object(error)))
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = call.receiver else {
        return pin!(primitive_receiver(host, budget, heap, method)).await;
    };
    if method == RegExpMethod::Next {
        return pin!(jillclimb_regexp_iterator::next(host, budget, heap, id)).await;
    }
    let input = call.arg(0);
    if method == RegExpMethod::MatchAll {
        return pin!(jillclimb_regexp_iterator::create(
            host, budget, heap, id, input
        ))
        .await;
    }
    let Some(subject) = List::primitive(input)? else {
        return Ok(TYPE_ERROR);
    };
    let operation = if method == RegExpMethod::Match {
        let Some(flags) = jillclimb_regexp_get::native_flags(host, budget, heap, id)? else {
            return Ok(TYPE_ERROR);
        };
        let modes = Modes::scan(host, budget, flags.units(heap)?)?;
        if !modes.global {
            native_exec(host, budget, heap, id)?;
            let step = pin!(jillclimb_regexp_exec::begin_primitive(
                host, budget, heap, id, input
            ))
            .await?;
            return jillclimb_regexp_get::immediate(step);
        }
        Operation::Collect {
            unicode: modes.unicode,
        }
    } else if method == RegExpMethod::Search {
        Operation::Search
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(operation.run(host, budget, heap, id, input, subject)).await
}
