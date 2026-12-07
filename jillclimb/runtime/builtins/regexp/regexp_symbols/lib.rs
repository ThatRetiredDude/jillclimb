//! Native regular expression match, search and iteration protocols.

#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::RegExpMethod;
use jillclimb_policy::{Budget, Fault, Reservation, Resource};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_exec::{MatchHost, MatchStack, native_exec};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_index::{Modes, advance};
use jillclimb_regexp_instance::{LastIndex, PatternSource, read, reset};
use jillclimb_regexp_result::List;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const ZERO: Value = Value::Number(0.0);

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
        H: HeapHost + MatchHost,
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
        let (mut slots, mut guard) = pin!(original.reserve(host, budget)).await?;
        let pattern = original.parse_original(host, &mut guard, slots.as_mut())?;
        let mut stack = MatchStack::empty();
        let tracking = Tracking::receiver(heap, receiver, input)?;
        let Self::Collect { unicode } = self else {
            let found = pin!(stack.run(host, &mut guard, size.subject(heap)?, pattern, 0,)).await?;
            // A native g or y exec writes lastIndex on a miss as well as a hit.
            if !last.writable && (pattern.flags().global() || pattern.flags().sticky()) {
                drop((stack, slots, guard));
                budget.check(host)?;
                return Ok(TYPE_ERROR);
            }
            let mut history = None;
            let position = if let Some(found) = found {
                let index = found.capture(0).ok_or(Fault::InvalidState)?.start;
                history = tracking.matched(host, &mut guard, pattern.captures(), &found)?;
                f64::from(u32::try_from(index).map_err(|_| Fault::Overflow)?)
            } else {
                -1.0
            };
            drop((stack, slots, guard));
            heap.batch()
                .commit_regexp(host, budget, history.as_ref(), None, None)?;
            return Ok(BuiltinStep::Return(Value::Number(position)));
        };
        let mut scan = Collection {
            unicode,
            pattern,
            tracking,
            history: None,
        };
        pin!(scan.run(host, &mut guard, heap, &mut stack, &mut size, 0)).await?;
        if size.length() == 0 {
            drop((stack, slots, guard));
            if !last.set(host, budget, heap, receiver, ZERO)? {
                return Ok(TYPE_ERROR);
            }
            return Ok(BuiltinStep::Return(Value::Null));
        }
        pin!(size.reserve(host, &mut guard, heap)).await?;
        let mut batch = heap.batch();
        let (mut writer, array) = size.write(host, &mut guard, &mut batch)?;
        pin!(scan.run(
            host,
            &mut guard,
            &mut batch,
            &mut stack,
            &mut writer,
            size.length()
        ))
        .await?;
        if size.length() != writer.length() {
            return Err(Fault::InvalidState);
        }
        let history = scan.history;
        drop((stack, slots, guard));
        batch.commit_regexp(
            host,
            budget,
            history.as_ref(),
            Some((receiver, last.key, ZERO)),
            None,
        )?;
        Ok(BuiltinStep::Return(Value::Object(array)))
    }
}

struct Collection<'a> {
    unicode: bool,
    pattern: Pattern<'a>,
    tracking: Tracking,
    history: Option<History>,
}

impl Collection<'_> {
    /// Observable flags decide how to advance after an empty match.
    /// Native matching itself uses only the internal flags.
    async fn run<H>(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        heap: &mut Heap<H>,
        stack: &mut MatchStack<H>,
        list: &mut List,
        total: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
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
                self.history =
                    self.tracking
                        .matched(host, guard, self.pattern.captures(), &matched)?;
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
    H: HeapHost + MatchHost,
{
    if !matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
        return Err(Fault::Unsupported);
    }
    let subject = List::primitive(input)?.ok_or(Fault::InvalidState)?;
    let operation = Operation::Collect { unicode };
    pin!(operation.run(host, budget, heap, receiver, input, subject)).await
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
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
