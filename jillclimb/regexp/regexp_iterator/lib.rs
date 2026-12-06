//! Lazy `RegExp` string iteration with transactional capture publication.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, ErrorKind};
use coerce::{Text, to_number};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use length::Length;
use policy::{Budget, Fault, Resource};
use regexp_exec::{MatchHost, MatchStack, native_exec};
use regexp_history::Tracking;
use regexp_index::{Modes, advance};
use regexp_instance::{LastIndex, PatternSource, read};
use regexp_result::Captures;
use regexp_species::{Constructed, construct};
use value::{ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Copy the original index only after species construction. The iterator
/// retains the matcher object and the original string across calls to next.
pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    input: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    let Some(subject) = Text::new(input)? else {
        return Ok(TYPE_ERROR);
    };
    // The native construction path never calls the guest. Reserve for the
    // matcher, lastIndex key and property, iterator, and any newly spelled
    // primitive flags or source. Stored strings are shared. Roll back even
    // the intermediate clone if converting the original index fails.
    let spellings = if matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
        1
    } else {
        2
    };
    let mut slots = 4usize.checked_add(spellings).ok_or(Fault::Overflow)?;
    let mut units = Text::INLINE_UNITS
        .checked_mul(spellings)
        .and_then(|units| units.checked_add("lastIndex".len()))
        .ok_or(Fault::Overflow)?;
    if !matches!(input, Value::String(_)) {
        slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
        units = units
            .checked_add(subject.units(heap.strings()?)?.len())
            .ok_or(Fault::Overflow)?;
    }
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let (regexp, modes) = match pin!(construct(host, budget, &mut batch, receiver, false)).await? {
        Constructed::Matcher(id, modes) => (id, modes),
        Constructed::Abrupt(step) => return Ok(step),
    };
    let value = read(host, budget, &batch, receiver, &b"lastIndex".map(u16::from))?;
    let Some(start) = to_number(host, budget, &batch, value)? else {
        return Ok(TYPE_ERROR);
    };
    let value = Value::Number(Length::from_number(start).number());
    let last = LastIndex::get(host, budget, &batch, regexp)?;
    if !last.writable {
        return Ok(TYPE_ERROR);
    }
    let input = subject.intern(host, budget, &mut batch)?;
    let result = install(host, budget, &mut batch, regexp, input, modes)?;
    batch.commit_set(host, budget, regexp, last.key, value)?;
    Ok(BuiltinStep::Return(Value::Object(result)))
}

/// Install the new iterator in the caller's unpublished storage.
pub fn install<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    regexp: ObjectId,
    input: StringId,
    modes: Modes,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let kind = ObjectKind::RegExpStringIterator {
        regexp,
        input,
        global: modes.global,
        unicode: modes.unicode,
        done: false,
    };
    let prototype = heap.intrinsic(Intrinsic::RegExpStringIteratorPrototype)?;
    heap.create_object(host, budget, kind, Some(prototype))
}

/// Publish one guest match. Re-entry may already have finished this
/// iterator while the custom exec or a result getter was running.
pub async fn yield_match<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    matched: Option<ObjectId>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut kind = heap.kind(id)?;
    let ObjectKind::RegExpStringIterator { global, done, .. } = &mut kind else {
        return Err(Fault::InvalidState);
    };
    let finish = !*done && (matched.is_none() || !*global);
    pin!(heap.reserve(host, budget, iterator_result::SLOTS, iterator_result::UNITS)).await?;
    let mut batch = heap.batch();
    let value = matched.map_or(Value::Undefined, Value::Object);
    let result = iterator_result::create(host, budget, &mut batch, value, matched.is_none())?;
    if finish {
        *done = true;
        batch.commit_kind(host, budget, id, kind)?;
    } else {
        budget.check(host)?;
        batch.commit();
    }
    Ok(BuiltinStep::Return(Value::Object(result)))
}

pub async fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let ObjectKind::RegExpStringIterator {
        regexp,
        input,
        global,
        unicode,
        done,
    } = heap.kind(id)?
    else {
        return Ok(TYPE_ERROR);
    };
    if done {
        return pin!(yield_match(host, budget, heap, id, None)).await;
    }
    // Look up exec anew for each step. A guest can change the prototype
    // between calls, even while the matcher itself is inaccessible.
    native_exec(host, budget, heap, regexp)?;
    let ObjectKind::RegExp { source, flags, .. } = heap.kind(regexp)? else {
        return Ok(TYPE_ERROR);
    };
    let last = LastIndex::get(host, budget, heap, regexp)?;
    let Some(index) = last.length(host, budget, heap)? else {
        return Ok(TYPE_ERROR);
    };
    let original =
        PatternSource::new(heap.string(source)?, heap.string(flags)?).ok_or(Fault::InvalidState)?;
    let (mut slots, mut guard) = pin!(original.reserve(host, budget)).await?;
    let pattern = original
        .parse(host, &mut guard, slots.as_mut())?
        .ok_or(Fault::InvalidState)?;
    let mut stack = MatchStack::empty();
    let matched = pin!(stack.run(host, &mut guard, heap.string(input)?, pattern, index,)).await?;
    let track = pattern.flags().global() || pattern.flags().sticky();
    let mut update = track.then_some(0);
    let mut need_slots = iterator_result::SLOTS;
    let mut need_units = iterator_result::UNITS;
    let mut history = None;
    let captures = if let Some(matched) = matched {
        if last.writable || !track {
            history = Tracking::receiver(heap, regexp, Value::String(input))?.matched(
                host,
                &mut guard,
                pattern.captures(),
                &matched,
            )?;
        }
        let captures = Captures::measure(host, &mut guard, heap, input, pattern, matched)?;
        need_slots = need_slots
            .checked_add(captures.slots())
            .ok_or(Fault::Overflow)?;
        need_units = need_units
            .checked_add(captures.units())
            .ok_or(Fault::Overflow)?;
        if track {
            update = Some(captures.range().end);
        }
        if global && captures.range().is_empty() {
            let current = update.unwrap_or(index);
            update = Some(advance(heap.string(input)?, current, unicode).ok_or(Fault::Overflow)?);
        }
        Some(captures)
    } else {
        None
    };
    if update.is_some() && !last.writable {
        drop((stack, slots, guard));
        // With a non-global matcher, exec may have succeeded before
        // the iterator's own empty-match advancement throws.
        heap.batch()
            .commit_regexp(host, budget, history.as_ref(), None, None)?;
        return Ok(TYPE_ERROR);
    }
    let missed = captures.is_none();
    let finished = missed || !global;
    pin!(heap.reserve(host, &mut guard, need_slots, need_units)).await?;
    let mut batch = heap.batch();
    let value = if let Some(captures) = captures {
        Value::Object(captures.write(host, &mut guard, &mut batch)?)
    } else {
        Value::Undefined
    };
    let result = iterator_result::create(host, &mut guard, &mut batch, value, missed)?;
    drop((stack, slots, guard));
    budget.check(host)?;
    let write = if let Some(end) = update {
        let value = Value::Number(binary::from_int64(
            i64::try_from(end).map_err(|_| Fault::Overflow)?,
        ));
        Some((regexp, last.key, value))
    } else {
        None
    };
    batch.commit_regexp(
        host,
        budget,
        history.as_ref(),
        write,
        finished.then_some(id),
    )?;
    Ok(BuiltinStep::Return(Value::Object(result)))
}
