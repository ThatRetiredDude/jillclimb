//! Native `RegExp.prototype[Symbol.split]`.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Batch, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp::{Pattern, Syntax};
use jillclimb_regexp_exec::{MatchStack, RegExpAccess, native_exec};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_index::advance;
use jillclimb_regexp_instance::{IntrinsicClone, PatternSource, Rejection};
use jillclimb_regexp_result::List;
use jillclimb_regexp_species::species;
use jillclimb_value::{ObjectId, Value};

const FLAGS: usize = b"dgimsuvy".len();
const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Only for an inaccessible fresh species clone with intrinsic execution.
/// The clone's lastIndex is represented by the cursor and the match end.
struct Split<'n> {
    pattern: Pattern<'n>,
    limit: u32,
    tracking: Tracking,
    history: Option<History>,
}

impl Split<'_> {
    /// Retain reusable match frames during both inert passes. Publish only
    /// once the frame buffer and the outer pattern storage have been freed.
    async fn prepare<'h, H>(
        &mut self,
        host: &H,
        guard: &mut Budget,
        heap: &'h mut Heap<H>,
        mut size: List,
    ) -> Result<(Batch<'h, H>, ObjectId), Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let mut stack = MatchStack::new(host, guard)?;
        pin!(self.collect(host, &mut stack, &mut size.count(heap)?)).await?;
        pin!(size.reserve(host, stack.budget(), heap)).await?;
        let mut writer = size.write(host, stack.budget(), heap)?;
        pin!(self.collect(host, &mut stack, &mut writer.pass())).await?;
        writer.finish()
    }

    async fn collect<H>(
        &mut self,
        host: &H,
        stack: &mut MatchStack<'_, H::MatchBuffer>,
        list: &mut jillclimb_regexp_result::Pass<'_, H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let size = list.subject()?.len();
        let full_unicode = self.pattern.flags().full_unicode();
        let mut last = 0;
        let mut search = 0;
        // The empty input tests the splitter once. No other input starts a
        // search at the end, even if an empty match could succeed there.
        while search < size || size == 0 {
            stack.budget().charge_fuel(host, 1).await?;
            let (found, guard) =
                pin!(stack.run(host, list.subject()?, self.pattern, search,)).await?;
            // A successful empty match is visible even when split does
            // not append a substring, including on an empty subject.
            if list.measured().is_some()
                && let Some(matched) = &found
            {
                self.history =
                    self.tracking
                        .matched(host, guard, self.pattern.captures(), matched)?;
            }
            if size == 0 {
                if found.is_none() {
                    pin!(list.push(host, guard, Some(0..0))).await?;
                }
                return Ok(());
            }
            if let Some(found) = found {
                let span = found.whole();
                if span.start != search || span.end < search || span.end > size {
                    return Err(Fault::InvalidState);
                }
                if span.end != last {
                    pin!(list.push(host, guard, Some(last..search))).await?;
                    if list.length() == self.limit {
                        return Ok(());
                    }
                    for number in 1..=self.pattern.captures() {
                        pin!(list.push(
                            host,
                            guard,
                            found.capture(number).map_err(|_| Fault::InvalidState)?,
                        ))
                        .await?;
                        if list.length() == self.limit {
                            return Ok(());
                        }
                    }
                    last = span.end;
                    search = last;
                    continue;
                }
            }
            search = advance(list.subject()?, search, full_unicode).ok_or(Fault::Overflow)?;
        }
        pin!(list.push(host, stack.budget(), Some(last..size))).await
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let Some(array) = List::primitive(heap, call.arg(0))? else {
        return Ok(TYPE_ERROR);
    };
    let Some(target) = species(host, budget, heap, receiver)? else {
        return Ok(TYPE_ERROR);
    };
    let Some(observed) = jillclimb_regexp_get::native_flags(host, budget, heap, receiver)? else {
        return Ok(TYPE_ERROR);
    };
    let mut flags = [0; FLAGS];
    let sticky = sticky_flags(observed.units()?, &mut flags);
    // Custom species and exec suspend through jillclimb_regexp_split_call::begin.
    let (prototype, source) = IntrinsicClone::read(host, budget, heap, receiver, target)?.parts();
    let text;
    let units = if matches!(source, Value::Undefined) {
        &[][..]
    } else {
        let Some(value) = Text::new(source)? else {
            return Ok(TYPE_ERROR);
        };
        text = value;
        text.units(heap.strings()?)?
    };
    // Constructor property access and source conversion precede validating
    // the flags. Even a zero limit must validate the cloned pattern.
    let Some(pattern) = sticky.and_then(|flags| PatternSource::new(units, flags)) else {
        budget.check(host)?;
        return pin!(Rejection::Syntax(Syntax::Flags).raise(host, budget, heap)).await;
    };
    let mut slots = None;
    let prepared = pin!(pattern.reserve(host, budget, &mut slots)).await?;
    let (parsed, guard) = pin!(prepared.parse(host)).await.map_err(Fault::widen)?;
    let pattern = match parsed {
        Ok(pattern) => pattern,
        Err(cause) => {
            drop(slots);
            budget.check(host)?;
            return pin!(Rejection::Syntax(cause).raise(host, budget, heap)).await;
        }
    };
    let limit = if matches!(call.arg(1), Value::Undefined) {
        u32::MAX
    } else {
        let Some(n) = jillclimb_coerce::to_number(host, guard, heap, call.arg(1))? else {
            drop(slots);
            budget.check(host)?;
            return Ok(TYPE_ERROR);
        };
        jillclimb_binary::to_uint32(n)
    };
    let mut history = None;
    let (batch, id) = if limit == 0 {
        pin!(array.reserve(host, guard, heap)).await?;
        array.write(host, guard, heap)?.finish()?
    } else {
        // Only lastIndex is an own property of the fresh internal matcher.
        // If execution is intrinsic, no guest can observe this object.
        native_exec(host, guard, heap, prototype)?;
        let tracking = Tracking::intrinsic(call.arg(0))?;
        let mut scan = Split {
            pattern,
            limit,
            tracking,
            history: None,
        };
        let result = pin!(scan.prepare(host, guard, heap, array)).await?;
        history = scan.history;
        result
    };
    drop(slots);
    batch.commit_regexp(host, budget, history.as_ref(), None, None)?;
    Ok(BuiltinStep::Return(Value::Object(id)))
}

/// Longer strings necessarily contain an invalid or repeated flag. An
/// intrinsic constructor cannot expose a synthesized invalid spelling.
fn sticky_flags<'a>(input: &[u16], output: &'a mut [u16; FLAGS]) -> Option<&'a [u16]> {
    let mut len = input.len();
    output.get_mut(..len)?.copy_from_slice(input);
    if !input.contains(&u16::from(b'y')) {
        *output.get_mut(len)? = u16::from(b'y');
        len = len.checked_add(1)?;
    }
    output.get(..len)
}
