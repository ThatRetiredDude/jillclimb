//! Native regular expression match, search and iteration protocols.

#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use call::{BuiltinStep, Call, ErrorKind};
use coerce::to_string;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::RegExpMethod;
use policy::{Budget, Fault, Reservation, Resource};
use regexp::Pattern;
use regexp_exec::{MatchHost, exec, native_exec, run};
use regexp_index::{Modes, advance};
use regexp_instance::{LastIndex, PatternSource, get_flags, read, reset};
use regexp_result::List;
use value::{ObjectId, StringId, Value};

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
        input: StringId,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let ObjectKind::RegExp { source, flags } = heap.kind(receiver)? else {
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
        let original = PatternSource::new(heap.string(source)?, heap.string(flags)?)
            .ok_or(Fault::InvalidState)?;
        let (mut slots, mut guard) = pin!(original.reserve(host, budget)).await?;
        let pattern = original
            .parse(host, &mut guard, slots.as_mut())?
            .ok_or(Fault::InvalidState)?;
        let mut stack = None;
        let Self::Collect { unicode } = self else {
            let found = pin!(run(
                host,
                &mut guard,
                &mut stack,
                heap.string(input)?,
                pattern,
                0,
            ))
            .await?;
            let position = if let Some(found) = found {
                let index = found.capture(0).ok_or(Fault::InvalidState)?.start;
                f64::from(u32::try_from(index).map_err(|_| Fault::Overflow)?)
            } else {
                -1.0
            };
            // A native g or y exec writes lastIndex on a miss as well as a hit.
            let rejected = !last.writable && (pattern.flags().global() || pattern.flags().sticky());
            drop((stack, slots, guard));
            budget.check(host)?;
            if rejected {
                return Ok(TYPE_ERROR);
            }
            return Ok(BuiltinStep::Return(Value::Number(position)));
        };
        let scan = Collection {
            unicode,
            input,
            pattern,
        };
        let mut size = List::measure(input);
        pin!(scan.run(host, &mut guard, heap, &mut stack, &mut size)).await?;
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
        pin!(scan.run(host, &mut guard, &mut batch, &mut stack, &mut writer)).await?;
        if size.length() != writer.length() {
            return Err(Fault::InvalidState);
        }
        drop((stack, slots, guard));
        budget.check(host)?;
        batch.commit_set(host, budget, receiver, last.key, ZERO)?;
        Ok(BuiltinStep::Return(Value::Object(array)))
    }
}

struct Collection<'a> {
    unicode: bool,
    input: StringId,
    pattern: Pattern<'a>,
}

impl Collection<'_> {
    /// Observable flags decide how to advance after an empty match.
    /// Native matching itself uses only the internal flags.
    async fn run<H>(
        &self,
        host: &H,
        guard: &mut Reservation<'_>,
        heap: &mut Heap<H>,
        stack: &mut Option<H::MatchBuffer>,
        list: &mut List,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let mut index = 0;
        loop {
            let Some(matched) = pin!(run(
                host,
                guard,
                stack,
                heap.string(self.input)?,
                self.pattern,
                index,
            ))
            .await?
            else {
                return Ok(());
            };
            let whole = matched.capture(0).ok_or(Fault::InvalidState)?;
            if self.pattern.flags().global() || self.pattern.flags().sticky() {
                index = whole.end;
            }
            if whole.is_empty() {
                index = advance(heap.string(self.input)?, index, self.unicode)
                    .ok_or(Fault::Overflow)?;
            }
            list.push(host, guard, heap, Some(whole))?;
        }
    }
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
        return pin!(regexp_iterator::next(host, budget, heap, id)).await;
    }
    let Some(input) = pin!(to_string(host, budget, heap, call.arg(0))).await? else {
        return Ok(TYPE_ERROR);
    };
    if method == RegExpMethod::MatchAll {
        return pin!(regexp_iterator::create(host, budget, heap, id, input)).await;
    }
    let operation = if method == RegExpMethod::Match {
        let result = pin!(get_flags(host, budget, heap, id)).await?;
        let BuiltinStep::Return(raw) = result else {
            return Ok(result);
        };
        let Some(flags) = pin!(to_string(host, budget, heap, raw)).await? else {
            return Ok(TYPE_ERROR);
        };
        let modes = Modes::scan(host, budget, heap.string(flags)?)?;
        if !modes.global {
            return pin!(exec(host, budget, heap, id, input)).await;
        }
        Operation::Collect {
            unicode: modes.unicode,
        }
    } else if method == RegExpMethod::Search {
        Operation::Search
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(operation.run(host, budget, heap, id, input)).await
}
