//! Lazy `RegExp` string iteration with transactional capture publication.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::{MatchStack, RegExpAccess, native_exec};
use jillclimb_regexp_history::History;
use jillclimb_regexp_index::advance;
use jillclimb_regexp_instance::{LastIndex, PatternSource};
use jillclimb_regexp_result::{Captures, Found};
use jillclimb_regexp_species::PendingMatcher;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Stage the iterator update and history while capture measurement can suspend.
struct NativeResult {
    regexp: ObjectId,
    global: bool,
    unicode: bool,
    last: LastIndex,
    index: usize,
    update: Option<usize>,
    history: Option<History>,
}

impl NativeResult {
    async fn measure<'h, 'p, 'w, H>(
        &mut self,
        host: &H,
        track: bool,
        matched: Option<Found<'h, 'p, 'w, H>>,
    ) -> Result<Option<Captures<'h, 'p, 'w, H>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(mut matched) = matched else {
            self.update = track.then_some(0);
            return Ok(None);
        };
        if self.last.writable() || !track {
            self.history = matched.history(host, self.regexp)?;
        }
        let captures = pin!(matched.measure(host)).await?;
        self.update = track.then_some(captures.range().end);
        if self.global && captures.range().is_empty() {
            let current = self.update.unwrap_or(self.index);
            self.update =
                Some(advance(captures.subject()?, current, self.unicode).ok_or(Fault::Overflow)?);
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
            Some((self.regexp, self.last.key(), value))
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
    let outcome = {
        let staged = pin!(PendingMatcher::new(host, budget, heap, receiver, false)).await?;
        match staged {
            Ok(pending) => pending.commit(&subject)?,
            Err(reason) => Err(reason),
        }
    };
    // The temporary flags and matcher are gone before we allocate a diagnostic.
    match outcome {
        Ok(id) => Ok(BuiltinStep::Return(Value::Object(id))),
        Err(reason) => pin!(reason.raise(host, budget, heap)).await,
    }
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
    let ObjectKind::RegExpStringIterator { global, done, .. } = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    let finish = !done && (matched.is_none() || !global);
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
    batch.commit_regexp(host, budget, None, None, finish.then_some(id))?;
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
    let mut slots = None;
    let prepared = pin!(original.reserve(host, budget, &mut slots)).await?;
    let (pattern, guard) = pin!(prepared.parse_original(host))
        .await
        .map_err(Fault::widen)?;
    let mut stack = MatchStack::new(host, guard)?;
    let track = pattern.flags().global() || pattern.flags().sticky();
    let matched = pin!(Found::search(
        host,
        &mut stack,
        heap,
        Value::String(input),
        pattern,
        index
    ))
    .await?;
    let mut result = NativeResult {
        regexp,
        global,
        unicode,
        last,
        index,
        update: None,
        history: None,
    };

    let captures = pin!(result.measure(host, track, matched)).await?;
    if result.update.is_some() && !result.last.writable() {
        drop(stack);
        drop(slots);
        // With a non-global matcher, exec may have succeeded before
        // the iterator's own empty-match advancement throws.
        heap.batch()
            .commit_regexp(host, budget, result.history.as_ref(), None, None)?;
        return Ok(TYPE_ERROR);
    }
    let missed = captures.is_none();
    let extra = jillclimb_iterator_result::SLOTS;
    let units = jillclimb_iterator_result::UNITS;
    let (mut batch, value, guard) = if let Some(captures) = captures {
        let (batch, object, guard) = pin!(captures.write(host, extra, units)).await?;
        (batch, Value::Object(object), guard)
    } else {
        let guard = stack.budget();
        pin!(heap.reserve(host, guard, extra, units)).await?;
        (heap.batch(), Value::Undefined, guard)
    };
    let item = jillclimb_iterator_result::create(host, guard, &mut batch, value, missed)?;
    drop(stack);
    drop(slots);
    result.commit(host, budget, batch, item, (missed || !global).then_some(id))
}
