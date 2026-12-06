//! Native `RegExp.prototype[Symbol.split]`.

#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Batch, Heap, HeapHost, ObjectKind};
use policy::{Budget, Fault, Reservation, Resource};
use regexp::Pattern;
use regexp_exec::{MatchHost, native_exec, run};
use regexp_index::advance;
use regexp_instance::PatternSource;
use regexp_result::List;
use regexp_species::{Constructed, construct};
use value::{ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Only for an inaccessible fresh species clone with intrinsic execution.
/// The clone's lastIndex is represented by the cursor and the match end.
struct Split<'n> {
    pattern: Pattern<'n>,
    input: StringId,
    limit: u32,
}

impl Split<'_> {
    /// Retain reusable match frames during both inert passes. Publish only
    /// once the frame buffer and the outer pattern storage have been freed.
    async fn prepare<'h, H>(
        &self,
        host: &H,
        guard: &mut Reservation<'_>,
        heap: &'h mut Heap<H>,
    ) -> Result<(Batch<'h, H>, ObjectId), Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let mut size = List::measure(self.input);
        let mut stack = None;
        self.collect(host, guard, heap, &mut stack, &mut size)
            .await?;
        size.reserve(host, guard, heap).await?;
        let mut batch = heap.batch();
        let (mut writer, array) = size.write(host, guard, &mut batch)?;
        self.collect(host, guard, &mut batch, &mut stack, &mut writer)
            .await?;
        if writer.length() != size.length() {
            return Err(Fault::InvalidState);
        }
        Ok((batch, array))
    }

    async fn collect<H>(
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
        let size = heap.string(self.input)?.len();
        let full_unicode = self.pattern.flags().full_unicode();
        let mut last = 0;
        let mut search = 0;
        // The empty input tests the splitter once. No other input starts a
        // search at the end, even if an empty match could succeed there.
        while search < size || size == 0 {
            guard.charge(host, Resource::Fuel, 1)?;
            let found = run(
                host,
                guard,
                stack,
                heap.string(self.input)?,
                self.pattern,
                search,
            )
            .await?;
            if size == 0 {
                if found.is_none() {
                    list.push(host, guard, heap, Some(0..0))?;
                }
                return Ok(());
            }
            if let Some(found) = found {
                let span = found.capture(0).ok_or(Fault::InvalidState)?;
                if span.start != search || span.end < search || span.end > size {
                    return Err(Fault::InvalidState);
                }
                if span.end != last {
                    list.push(host, guard, heap, Some(last..search))?;
                    if list.length() == self.limit {
                        return Ok(());
                    }
                    for number in 1..=self.pattern.captures() {
                        list.push(host, guard, heap, found.capture(number))?;
                        if list.length() == self.limit {
                            return Ok(());
                        }
                    }
                    last = span.end;
                    search = last;
                    continue;
                }
            }
            search =
                advance(heap.string(self.input)?, search, full_unicode).ok_or(Fault::Overflow)?;
        }
        list.push(host, guard, heap, Some(last..size))
    }
}

/// Coercion and species selection are observable even with a zero limit.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let Some(input) = coerce::to_string(host, budget, heap, call.arg(0)).await? else {
        return Ok(TYPE_ERROR);
    };
    let (id, modes) = match construct(host, budget, heap, receiver, true).await? {
        Constructed::Matcher(id, modes) => (id, modes),
        Constructed::Abrupt(step) => return Ok(step),
    };
    let limit = if matches!(call.arg(1), Value::Undefined) {
        u32::MAX
    } else {
        let Some(limit) = coerce::to_number(host, budget, heap, call.arg(1))? else {
            return Ok(TYPE_ERROR);
        };
        binary::to_uint32(limit)
    };
    result(host, budget, heap, id, input, limit, modes.unicode).await
}

async fn result<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    input: StringId,
    limit: u32,
    unicode: bool,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    let (batch, array) = if limit == 0 {
        let size = List::measure(input);
        size.reserve(host, budget, heap).await?;
        let mut batch = heap.batch();
        let (_, array) = size.write(host, budget, &mut batch)?;
        (batch, array)
    } else {
        // TODO(anp) Execute custom species and exec hooks through the
        // resumable guest-call path. Never replay their effects.
        native_exec(host, budget, heap, id)?;
        let ObjectKind::RegExp { source, flags } = heap.kind(id)? else {
            return Err(Fault::Unsupported);
        };
        let text = PatternSource::new(heap.string(source)?, heap.string(flags)?)
            .ok_or(Fault::InvalidState)?;
        let (mut slots, mut guard) = text.reserve(host, budget).await?;
        let pattern = text
            .parse(host, &mut guard, slots.as_mut())?
            .ok_or(Fault::InvalidState)?;
        if !pattern.flags().sticky() || pattern.flags().full_unicode() != unicode {
            return Err(Fault::InvalidState);
        }
        let scan = Split {
            input,
            pattern,
            limit,
        };
        scan.prepare(host, &mut guard, heap).await?
    };
    // Host scratch destructors may request cancellation.
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(array)))
}
