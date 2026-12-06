//! `RegExp` execution with explicit, resumable match storage.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, RegExpMethod};
use policy::{Budget, Fault, Limit, Reservation, Resource};
use regexp_host::PatternHost;
use regexp_instance::{LastIndex, PatternSource, fault, read};
use regexp_match::{Matcher, Outcome};
use value::{ObjectId, StringId, Value};

pub use regexp_match::Frame as MatchFrame;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Scratch storage for one match and for the ordered results used by replace.
/// Each request must expose exactly the requested capacity in both views.
pub trait MatchHost: PatternHost {
    type MatchBuffer: AsRef<[MatchFrame]> + AsMut<[MatchFrame]>;
    type MatchResults: AsRef<[ObjectId]> + AsMut<[ObjectId]>;

    fn regexp_match(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::MatchBuffer, Self::Error>>;
    fn match_results(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::MatchResults, Self::Error>>;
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
            let mut matcher = Matcher::new(pattern, heap.string(input)?, index);
            let mut stack: Option<H::MatchBuffer> = None;
            loop {
                let scratch: &mut [MatchFrame] = stack.as_mut().map_or(&mut [], AsMut::as_mut);
                let outcome = matcher
                    .run(scratch, || guard.charge(host, Resource::Fuel, 1))
                    .map_err(fault)?;
                match outcome {
                    Outcome::NeedSpace(need) => {
                        stack = Some(grow(host, &mut guard, stack, need).await?);
                    }
                    Outcome::NoMatch => {
                        let value = match self {
                            Self::ResultArray => Value::Null,
                            Self::Boolean => Value::Boolean(false),
                        };
                        break Finished::Scalar(value, update.then_some(0));
                    }
                    Outcome::Matched(matched) => {
                        if update && !last.writable {
                            break Finished::ReadOnly;
                        }
                        // A native test exposes only a Boolean and lastIndex.
                        if let Self::Boolean = self {
                            let end = matched.capture(0).ok_or(Fault::InvalidState)?.end;
                            let end = u32::try_from(end).map_err(|_| Fault::Overflow)?;
                            break Finished::Scalar(Value::Boolean(true), update.then_some(end));
                        }
                        let update = update.then_some((id, last.key));
                        let pending = regexp_result::prepare(
                            host, &mut guard, heap, input, pattern, matched, update,
                        )
                        .await?;
                        break Finished::Pending(pending);
                    }
                }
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

fn native_exec<H>(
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

/// Keep both frame buffers charged until the complete prefix is copied.
/// A dropped future releases the new request and the enclosing reservation.
async fn grow<H>(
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
    let mut count = previous.checked_mul(2).unwrap_or(need).max(need);
    let remaining = match guard.policy().limit(Resource::MemoryBytes) {
        Limit::Finite(max) => max
            .checked_sub(guard.used(Resource::MemoryBytes))
            .ok_or(Fault::InvalidState)?,
        Limit::Unlimited => usize::MAX,
    };
    let size = size_of::<MatchFrame>();
    if count
        .checked_mul(size)
        .is_none_or(|bytes| bytes > remaining || isize::try_from(bytes).is_err())
    {
        count = need;
    }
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
        guard.shrink(previous.checked_mul(size).ok_or(Fault::Overflow)?)?;
    }
    Ok(fresh)
}
