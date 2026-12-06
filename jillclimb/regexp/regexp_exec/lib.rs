//! `RegExp` execution with explicit, resumable match storage.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, RegExpMethod};
use policy::{Budget, Fault, Reservation, Resource};
use regexp::Pattern;
use regexp_host::PatternHost;
use regexp_instance::{LastIndex, PatternSource, fault, read};
use regexp_match::{Matcher, Outcome};
use value::{ObjectId, StringId, Value};

pub use regexp_match::{Frame as MatchFrame, Match};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Scratch storage for one match.
/// Each request must expose exactly the requested capacity in both views.
pub trait MatchHost: PatternHost {
    type MatchBuffer: AsRef<[MatchFrame]> + AsMut<[MatchFrame]>;

    fn regexp_match(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::MatchBuffer, Self::Error>>;
}

#[derive(Clone, Copy)]
enum Output {
    ResultArray,
    Boolean,
}

impl Output {
    /// Require an actual instance even when "exec" is absent or non-callable.
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
        input: StringId,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let ObjectKind::RegExp { source, flags } = heap.kind(id)? else {
            return Ok(TYPE_ERROR);
        };
        let last = LastIndex::get(host, budget, heap, id)?;
        // Coercion is observable even if neither g nor y is set.
        let Some(index) = last.length(host, budget, heap)? else {
            return Ok(TYPE_ERROR);
        };
        let original = PatternSource::new(heap.string(source)?, heap.string(flags)?)
            .ok_or(Fault::InvalidState)?;
        let finished = {
            let (mut slots, mut guard) = original.reserve(host, budget).await?;
            let pattern = original
                .parse(host, &mut guard, slots.as_mut())?
                .ok_or(Fault::InvalidState)?;
            let update = pattern.flags().global() || pattern.flags().sticky();
            let mut stack = None;
            let result = run(
                host,
                &mut guard,
                &mut stack,
                heap.string(input)?,
                pattern,
                index,
            )
            .await?;
            match result {
                _ if update && !last.writable => Finished::ReadOnly,
                None => {
                    let value = match self {
                        Self::ResultArray => Value::Null,
                        Self::Boolean => Value::Boolean(false),
                    };
                    Finished::Scalar(value, update.then_some(0))
                }
                Some(matched) => match self {
                    Self::Boolean => {
                        let end = matched.capture(0).ok_or(Fault::InvalidState)?.end;
                        let end = u32::try_from(end).map_err(|_| Fault::Overflow)?;
                        Finished::Scalar(Value::Boolean(true), update.then_some(end))
                    }
                    Self::ResultArray => Finished::Pending(
                        regexp_result::prepare(
                            host,
                            &mut guard,
                            heap,
                            input,
                            pattern,
                            matched,
                            update.then_some((id, last.key)),
                        )
                        .await?,
                    ),
                },
            }
        };
        // Host storage destruction may request cancellation. Publish only
        // after both match frames and pattern slots have been released.
        budget.check(host)?;
        match finished {
            Finished::ReadOnly => Ok(TYPE_ERROR),
            Finished::Scalar(value, next) => {
                drop(finished);
                if let Some(end) = next
                    && !last.set(host, budget, heap, id, Value::Number(f64::from(end)))?
                {
                    return Ok(TYPE_ERROR);
                }
                Ok(BuiltinStep::Return(value))
            }
            Finished::Pending(pending) => Ok(BuiltinStep::Return(Value::Object(
                pending.commit(host, budget)?,
            ))),
        }
    }
}

enum Finished<'a, H: HeapHost> {
    Pending(regexp_result::Pending<'a, H>),
    Scalar(Value, Option<u32>),
    ReadOnly,
}

/// ECMA-262 `RegExpExec` performs a dynamic property lookup.
pub async fn exec<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    input: StringId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    native_exec(host, budget, heap, id)?;
    Output::ResultArray.run(host, budget, heap, id, input).await
}

/// Native exec checks internal slots before coercion and never looks up "exec".
/// Test coerces its argument before the dynamic lookup.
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
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if method == RegExpMethod::Exec && !matches!(heap.kind(id)?, ObjectKind::RegExp { .. }) {
        return Ok(TYPE_ERROR);
    }
    let Some(input) = coerce::to_string(host, budget, heap, call.arg(0)).await? else {
        return Ok(TYPE_ERROR);
    };
    let output = if method == RegExpMethod::Test {
        native_exec(host, budget, heap, id)?;
        Output::Boolean
    } else if method == RegExpMethod::Exec {
        Output::ResultArray
    } else {
        return Err(Fault::InvalidState);
    };
    output.run(host, budget, heap, id, input).await
}

/// Confirm that dynamic lookup would use native matching. The caller still
/// checks for internal slots when "exec" is absent or non-callable.
pub fn native_exec<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let value = read(host, budget, heap, id, &b"exec".map(u16::from))?;
    if let Value::Object(function) = value {
        let kind = heap.kind(function)?;
        if kind.is_callable()
            && !matches!(
                kind,
                ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Exec))
            )
        {
            // TODO(anp) Resume guest overrides and validate their return values.
            return Err(Fault::Unsupported);
        }
    }
    Ok(())
}

/// Search at a UTF-16 index. The stack may be reused for subsequent searches
/// under the same reservation after its capture ranges have been consumed.
pub async fn run<'w, H>(
    host: &H,
    guard: &mut Reservation<'_>,
    stack: &'w mut Option<H::MatchBuffer>,
    input: &[u16],
    pattern: Pattern<'_>,
    index: usize,
) -> Result<Option<Match<'w>>, Fault<H::Error>>
where
    H: MatchHost,
{
    let mut matcher = Matcher::new(pattern, input, index);
    let found = loop {
        let scratch: &mut [MatchFrame] = stack.as_mut().map_or(&mut [], AsMut::as_mut);
        match matcher
            .run(scratch, || guard.charge(host, Resource::Fuel, 1))
            .map_err(fault)?
        {
            Outcome::NeedSpace(need) => {
                *stack = Some(grow(host, guard, stack.take(), need).await?);
            }
            Outcome::NoMatch => return Ok(None),
            Outcome::Matched(matched) => break matched.descriptor(),
        }
    };
    // Borrow the unchanged capture prefix only after the last possible growth.
    let frames = stack.as_ref().map_or(&[][..], AsRef::as_ref);
    guard.check(host)?;
    Ok(Some(found.bind(frames).ok_or(Fault::Capacity)?))
}

/// Keep both frame buffers charged until the complete prefix is copied.
/// A dropped future releases the new request and the enclosing reservation.
/// Supply the previous buffer only with its original reservation guard.
pub async fn grow<H>(
    host: &H,
    guard: &mut Reservation<'_>,
    old: Option<H::MatchBuffer>,
    need: usize,
) -> Result<H::MatchBuffer, Fault<H::Error>>
where
    H: MatchHost,
{
    let previous = old.as_ref().map_or(0, |buffer| buffer.as_ref().len());
    if need <= previous {
        return Err(Fault::InvalidState);
    }
    let count = guard.growth::<MatchFrame, _>(previous, need, usize::MAX)?;
    guard.charge(host, Resource::Fuel, count)?;
    let mut fresh = guard
        .extend_storage(host, count, || host.regexp_match(count))
        .await?;
    if let Some(old) = old {
        let from = old.as_ref();
        let to = fresh.as_mut().get_mut(..previous).ok_or(Fault::Capacity)?;
        if from.len() != previous {
            return Err(Fault::Capacity);
        }
        for (&entry, slot) in from.iter().zip(to) {
            guard.charge(host, Resource::Fuel, 1)?;
            *slot = entry;
        }
        drop(old);
        guard.shrink(
            previous
                .checked_mul(size_of::<MatchFrame>())
                .ok_or(Fault::Overflow)?,
        )?;
    }
    Ok(fresh)
}
