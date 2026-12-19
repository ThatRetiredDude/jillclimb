//! Native `RegExp.prototype[Symbol.split]`.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Batch, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Host, Reservation};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_exec::{MatchStack, RegExpAccess, native_exec};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_index::advance;
use jillclimb_regexp_instance::{IntrinsicClone, PatternSource};
use jillclimb_regexp_result::List;
use jillclimb_regexp_species::species;
use jillclimb_value::{ObjectId, Value};

const FLAGS: usize = b"dgimsuvy".len();
const SYNTAX_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Syntax);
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
        guard: &mut Reservation<'_>,
        heap: &'h mut Heap<H>,
        mut size: List,
    ) -> Result<(Batch<'h, H>, ObjectId), Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let mut stack = MatchStack::empty();
        pin!(self.collect(host, guard, heap, &mut stack, &mut size, false)).await?;
        pin!(size.reserve(host, guard, heap)).await?;
        let mut batch = heap.batch();
        let (mut writer, array) = size.write(host, guard, &mut batch)?;
        pin!(self.collect(host, guard, &mut batch, &mut stack, &mut writer, true)).await?;
        if writer.length() != size.length() {
            return Err(Fault::InvalidState);
        }
        Ok((batch, array))
    }

    async fn collect<H>(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        heap: &mut Heap<H>,
        stack: &mut MatchStack<H::MatchBuffer>,
        list: &mut List,
        writing: bool,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let size = list.subject(heap)?.len();
        let full_unicode = self.pattern.flags().full_unicode();
        let mut last = 0;
        let mut search = 0;
        // The empty input tests the splitter once. No other input starts a
        // search at the end, even if an empty match could succeed there.
        while search < size || size == 0 {
            guard.charge_fuel(host, 1).await?;
            let found =
                pin!(stack.run(host, guard, list.subject(heap)?, self.pattern, search,)).await?;
            // A successful empty match is visible even when split does
            // not append a substring, including on an empty subject.
            if writing && let Some(matched) = &found {
                self.history =
                    self.tracking
                        .matched(host, guard, self.pattern.captures(), matched)?;
            }
            if size == 0 {
                if found.is_none() {
                    pin!(list.push(host, guard, heap, Some(0..0))).await?;
                }
                return Ok(());
            }
            if let Some(found) = found {
                let span = found.capture(0).ok_or(Fault::InvalidState)?;
                if span.start != search || span.end < search || span.end > size {
                    return Err(Fault::InvalidState);
                }
                if span.end != last {
                    pin!(list.push(host, guard, heap, Some(last..search))).await?;
                    if list.length() == self.limit {
                        return Ok(());
                    }
                    for number in 1..=self.pattern.captures() {
                        pin!(list.push(host, guard, heap, found.capture(number))).await?;
                        if list.length() == self.limit {
                            return Ok(());
                        }
                    }
                    last = span.end;
                    search = last;
                    continue;
                }
            }
            search = advance(list.subject(heap)?, search, full_unicode).ok_or(Fault::Overflow)?;
        }
        pin!(list.push(host, guard, heap, Some(last..size))).await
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
    let Some(array) = List::primitive(call.arg(0))? else {
        return Ok(TYPE_ERROR);
    };
    let Some(target) = species(host, budget, heap, receiver)? else {
        return Ok(TYPE_ERROR);
    };
    let Some(observed) = jillclimb_regexp_get::native_flags(host, budget, heap, receiver)? else {
        return Ok(TYPE_ERROR);
    };
    let mut flags = [0; FLAGS];
    let sticky = sticky_flags(observed.units(heap)?, &mut flags);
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
        return Ok(SYNTAX_ERROR);
    };
    let (pattern, mut slots, mut guard) = pin!(pattern.reserve(host, budget)).await?;
    let parsed = match pin!(pattern.parse(host, &mut guard, slots.as_mut())).await {
        Ok(pattern) => pattern,
        Err(error) => return Err(error.widen()),
    };
    let Some(pattern) = parsed else {
        drop((slots, guard));
        budget.check(host)?;
        return Ok(SYNTAX_ERROR);
    };
    let limit = if matches!(call.arg(1), Value::Undefined) {
        u32::MAX
    } else {
        let Some(n) = jillclimb_coerce::to_number(host, &mut guard, heap, call.arg(1))? else {
            drop((slots, guard));
            budget.check(host)?;
            return Ok(TYPE_ERROR);
        };
        jillclimb_binary::to_uint32(n)
    };
    let mut history = None;
    let (batch, id) = if limit == 0 {
        pin!(array.reserve(host, &mut guard, heap)).await?;
        let mut batch = heap.batch();
        let (_, id) = array.write(host, &mut guard, &mut batch)?;
        (batch, id)
    } else {
        // Only lastIndex is an own property of the fresh internal matcher.
        // If execution is intrinsic, no guest can observe this object.
        native_exec(host, &mut guard, heap, prototype)?;
        let tracking = Tracking::intrinsic(call.arg(0))?;
        let mut scan = Split {
            pattern,
            limit,
            tracking,
            history: None,
        };
        let result = pin!(scan.prepare(host, &mut guard, heap, array)).await?;
        history = scan.history;
        result
    };
    drop((slots, guard));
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
