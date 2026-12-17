//! Lazy `RegExp` string iteration with transactional capture publication.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::{Text, to_number};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_exec::{Match, MatchStack, RegExpAccess, native_exec};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_index::{Modes, advance};
use jillclimb_regexp_instance::{LastIndex, PatternSource, read};
use jillclimb_regexp_result::Captures;
use jillclimb_regexp_species::{Constructed, construct};
use jillclimb_value::{ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Effects of one native match. Keep the synchronous validation and
/// measurements off the async stack while the host supplies storage.
struct NativeResult {
    regexp: ObjectId,
    input: StringId,
    global: bool,
    unicode: bool,
    last: LastIndex,
    index: usize,
    slots: usize,
    units: usize,
    update: Option<usize>,
    history: Option<History>,
}

impl NativeResult {
    fn measure<'p, 'w, H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        pattern: Pattern<'p>,
        matched: Option<Match<'w>>,
    ) -> Result<Option<Captures<'p, 'w>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let track = pattern.flags().global() || pattern.flags().sticky();
        let Some(matched) = matched else {
            self.update = track.then_some(0);
            return Ok(None);
        };
        if self.last.writable || !track {
            self.history = Tracking::receiver(heap, self.regexp, Value::String(self.input))?
                .matched(host, budget, pattern.captures(), &matched)?;
        }
        let captures = Captures::measure(host, budget, heap, self.input, pattern, matched)?;
        self.slots = self
            .slots
            .checked_add(captures.slots())
            .ok_or(Fault::Overflow)?;
        self.units = self
            .units
            .checked_add(captures.units())
            .ok_or(Fault::Overflow)?;
        self.update = track.then_some(captures.range().end);
        if self.global && captures.range().is_empty() {
            let current = self.update.unwrap_or(self.index);
            self.update = Some(
                advance(heap.string(self.input)?, current, self.unicode).ok_or(Fault::Overflow)?,
            );
        }
        Ok(Some(captures))
    }

    fn commit<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        batch: Batch<'_, H>,
        item: ObjectId,
        finished: Option<ObjectId>,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        let write = if let Some(end) = self.update {
            let value = Value::Number(jillclimb_binary::from_int64(
                i64::try_from(end).map_err(|_| Fault::Overflow)?,
            ));
            Some((self.regexp, self.last.key, value))
        } else {
            None
        };
        batch.commit_regexp(host, budget, self.history.as_ref(), write, finished)?;
        Ok(BuiltinStep::Return(Value::Object(item)))
    }
}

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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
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
    let result = pin!(construct(host, budget, &mut batch, receiver, false)).await?;
    let (regexp, modes) = match result {
        Constructed::Matcher(id, modes) => (id, modes),
        Constructed::Abrupt(reason) => {
            // Discard the temporary flag spelling before reserving the diagnostic.
            drop(batch);
            return pin!(reason.raise(host, budget, heap)).await;
        }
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
    pin!(heap.reserve(
        host,
        budget,
        jillclimb_iterator_result::SLOTS,
        jillclimb_iterator_result::UNITS
    ))
    .await?;
    let mut batch = heap.batch();
    let value = matched.map_or(Value::Undefined, Value::Object);
    let result =
        jillclimb_iterator_result::create(host, budget, &mut batch, value, matched.is_none())?;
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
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
    let original = PatternSource::original(heap, source, flags)?;
    let (original, mut slots, mut guard) = pin!(original.reserve(host, budget)).await?;
    let pattern = match pin!(original.parse_original(host, &mut guard, slots.as_mut())).await {
        Ok(pattern) => pattern,
        Err(error) => return Err(error.widen()),
    };
    let mut stack = MatchStack::empty();
    let matched = pin!(stack.run(host, &mut guard, heap.string(input)?, pattern, index)).await?;
    let mut result = NativeResult {
        regexp,
        input,
        global,
        unicode,
        last,
        index,
        slots: jillclimb_iterator_result::SLOTS,
        units: jillclimb_iterator_result::UNITS,
        update: None,
        history: None,
    };

    let captures = result.measure(host, &mut guard, heap, pattern, matched)?;
    if result.update.is_some() && !result.last.writable {
        drop((stack, slots, guard));
        // With a non-global matcher, exec may have succeeded before
        // the iterator's own empty-match advancement throws.
        heap.batch()
            .commit_regexp(host, budget, result.history.as_ref(), None, None)?;
        return Ok(TYPE_ERROR);
    }
    let missed = captures.is_none();
    pin!(heap.reserve(host, &mut guard, result.slots, result.units)).await?;
    let mut batch = heap.batch();
    let value = if let Some(captures) = captures {
        Value::Object(captures.write(host, &mut guard, &mut batch)?)
    } else {
        Value::Undefined
    };
    let item = jillclimb_iterator_result::create(host, &mut guard, &mut batch, value, missed)?;
    drop((stack, slots, guard));
    result.commit(host, budget, batch, item, (missed || !global).then_some(id))
}
