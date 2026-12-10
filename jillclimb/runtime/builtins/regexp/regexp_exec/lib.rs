//! `RegExp` execution with explicit, resumable match storage.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_heap_storage::Storage;
use jillclimb_intrinsic::{Builtin, RegExpMethod};
use jillclimb_policy::{Budget, Fault, Reservation, Stop};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_get::immediate;
use jillclimb_regexp_history::Tracking;
use jillclimb_regexp_host::PatternHost;
use jillclimb_regexp_instance::{LastIndex, PatternSource, fault, read};
use jillclimb_regexp_match::{Matcher, Outcome};
use jillclimb_regexp_steps::Op;
use jillclimb_value::{ObjectId, StringId, Value};

pub use jillclimb_regexp_match::{Frame as MatchFrame, Match};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Scratch storage for one match.
/// Each request must expose exactly the requested capacity in both views.
pub trait MatchHost: PatternHost {
    type MatchBuffer: AsRef<[MatchFrame]> + AsMut<[MatchFrame]> + Send;

    fn regexp_match(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::MatchBuffer, Self::Error>> + Send;
}

/// A guest frame awaiting a getter, an override, or primitive conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Get(Search),
    Result(Output),
    Convert(Conversion, jillclimb_regexp_steps::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Input(ObjectId, Output),
    Index(Search),
}

#[derive(Clone, Copy, Debug)]
struct Search {
    id: ObjectId,
    input: Value,
    output: Output,
}

impl Search {
    async fn start<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        hook: Option<Value>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let value = if let Some(hook) = hook {
            hook
        } else {
            let name = b"exec".map(u16::from);
            let step = pin!(jillclimb_proxy_trap::read_named(
                host, budget, heap, self.id, &name
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|()| Resume(After::Get(self))));
            };
            value
        };
        if let Some(callee) = custom(heap, value)? {
            // A guest override can retain its string argument.
            let input = pin!(jillclimb_coerce::to_string(host, budget, heap, self.input))
                .await?
                .ok_or(Fault::InvalidState)?;
            return Ok(CallStep::Call {
                callee,
                receiver: Value::Object(self.id),
                args: Arguments::One(Value::String(input)),
                resume: Resume(After::Result(self.output)),
            });
        }
        // A non-callable override falls back to RegExpBuiltinExec.
        if !matches!(heap.kind(self.id)?, ObjectKind::RegExp { .. }) {
            return Ok(CallStep::Complete(TYPE_ERROR));
        }
        let mut last = LastIndex::get(host, budget, heap, self.id)?;
        if let Value::Object(_) = last.value {
            let step = pin!(jillclimb_regexp_steps::begin(
                host,
                budget,
                heap,
                Op::Number(last.value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(
                    step.map_resume(|state| Resume(After::Convert(Conversion::Index(self), state)))
                );
            };
            last.value = value;
        }
        Ok(CallStep::Complete(
            pin!(self.run(host, budget, heap, last)).await?,
        ))
    }

    /// Require an actual instance even when "exec" is absent or non-callable.
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        last: LastIndex,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let Self { id, input, output } = self;
        let ObjectKind::RegExp { source, flags, .. } = heap.kind(id)? else {
            return Ok(TYPE_ERROR);
        };
        // Coercion is observable even if neither g nor y is set.
        let Some(index) = last.length(host, budget, heap)? else {
            return Ok(TYPE_ERROR);
        };
        let original = PatternSource::original(heap, source, flags)?;
        let mut history = None;
        let finished = {
            let (mut slots, mut guard) = pin!(original.reserve(host, budget)).await?;
            let pattern = original.parse_original(host, &mut guard, slots.as_mut())?;
            let update = pattern.flags().global() || pattern.flags().sticky();
            let mut stack = MatchStack::empty();
            let text = Text::converted(input)?;
            let result = pin!(stack.run(
                host,
                &mut guard,
                text.units(heap.strings()?)?,
                pattern,
                index,
            ))
            .await?;
            match result {
                _ if update && !last.writable => Finished::ReadOnly,
                None => {
                    let value = match output {
                        Output::ResultArray => Value::Null,
                        Output::Boolean => Value::Boolean(false),
                    };
                    Finished::Scalar(value, update.then_some(0))
                }
                Some(matched) => {
                    history = Tracking::receiver(heap, id, input)?.matched(
                        host,
                        &mut guard,
                        pattern.captures(),
                        &matched,
                    )?;
                    match output {
                        Output::Boolean => {
                            let end = matched.capture(0).ok_or(Fault::InvalidState)?.end;
                            let end = u32::try_from(end).map_err(|_| Fault::Overflow)?;
                            Finished::Scalar(Value::Boolean(true), update.then_some(end))
                        }
                        Output::ResultArray => Finished::Pending(
                            pin!(jillclimb_regexp_result::prepare_primitive(
                                host,
                                &mut guard,
                                heap,
                                input,
                                pattern,
                                matched,
                                update.then_some((id, last.key)),
                            ))
                            .await?,
                        ),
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
                if history.is_some() || next.is_some() {
                    let write = next.map(|end| (id, last.key, Value::Number(f64::from(end))));
                    heap.batch()
                        .commit_regexp(host, budget, history.as_ref(), write, None)?;
                }
                Ok(BuiltinStep::Return(value))
            }
            Finished::Pending(pending) => Ok(BuiltinStep::Return(Value::Object(pending.commit(
                host,
                budget,
                history.as_ref(),
            )?))),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Output {
    ResultArray,
    Boolean,
}

impl Output {
    /// An override is required to return an object or null, including test.
    const fn result(self, value: Value) -> BuiltinStep {
        if !matches!(value, Value::Object(_) | Value::Null) {
            return TYPE_ERROR;
        }
        BuiltinStep::Return(match self {
            Self::ResultArray => value,
            Self::Boolean => Value::Boolean(matches!(value, Value::Object(_))),
        })
    }
}

enum Finished<'a, H: HeapHost> {
    Pending(jillclimb_regexp_result::Pending<'a, H>),
    Scalar(Value, Option<u32>),
    ReadOnly,
}

/// Reusable scratch under a single live pattern reservation. Every host
/// view must expose exactly the extent accepted at the last growth.
pub struct MatchStack<H>
where
    H: MatchHost,
{
    storage: Storage<H::MatchBuffer>,
}

impl<H> MatchStack<H>
where
    H: MatchHost,
{
    pub const fn empty() -> Self {
        Self {
            storage: Storage::empty(),
        }
    }

    pub fn frames(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<&mut [MatchFrame], Fault<H::Error>> {
        let frames = self.storage.write();
        budget.check(host)?;
        frames
    }

    /// A successful match borrows the saved captures until the next search.
    pub async fn run(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        input: &[u16],
        pattern: Pattern<'_>,
        index: usize,
    ) -> Result<Option<Match<'_>>, Fault<H::Error>> {
        let mut matcher = Matcher::new(pattern, input, index);
        let found = loop {
            let frames = self.frames(host, guard)?;
            match matcher
                .advance(frames, || guard.try_fuel(host).map_err(Stop::fault))
                .map_err(fault)?
            {
                None => guard.enter(host).await?,
                Some(Outcome::NeedSpace(need)) => pin!(self.grow(host, guard, need)).await?,
                Some(Outcome::NoMatch) => return Ok(None),
                Some(Outcome::Matched(matched)) => break matched.descriptor(),
            }
        };
        let frames = self.storage.read();
        guard.check(host)?;
        Ok(Some(found.bind(frames?).ok_or(Fault::Capacity)?))
    }

    /// Charge both buffers during transfer. On a failed view or copy, the
    /// nested reservation drops with the replacement, preserving the prefix.
    pub async fn grow(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        need: usize,
    ) -> Result<(), Fault<H::Error>> {
        let previous = self.storage.capacity();
        let old_bytes = previous
            .checked_mul(size_of::<MatchFrame>())
            .ok_or(Fault::Overflow)?;
        if need <= previous || guard.storage_bytes().ok_or(Fault::InvalidState)? < old_bytes {
            return Err(Fault::InvalidState);
        }
        let count = guard.growth::<MatchFrame, _>(previous, need, usize::MAX)?;
        guard.charge_fuel(host, count).await?;
        let (buffer, mut live) =
            pin!(guard.storage(host, count, || host.regexp_match(count))).await?;
        let mut fresh = Storage::accepted(buffer, count);
        if previous != 0 {
            let source = self.storage.read();
            live.check(host)?;
            let source = source?;
            let target = fresh.write();
            live.check(host)?;
            jillclimb_heap_storage::copy(host, &mut live, source, target?)?;
        }
        live.check(host)?;
        let bytes = live.storage_bytes().ok_or(Fault::InvalidState)?;
        live.keep();
        guard.reclaim_storage(bytes)?;
        self.storage = fresh;
        guard.shrink(old_bytes)?;
        guard.check(host)
    }
}

/// ECMA-262 `RegExpExec`. The result must be an object or null,
/// even when the receiver has no `RegExp` internal slots.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    input: StringId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    pin!(begin_primitive(
        host,
        budget,
        heap,
        id,
        Value::String(input)
    ))
    .await
}

/// Perform dynamic `RegExpExec` after observable input conversion.
/// Inline primitive spellings reach the heap only for a guest call or
/// together with the native result array that exposes its input.
pub async fn begin_primitive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    input: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge_fuel(host, 1).await?;
    let search = Search {
        id,
        input,
        output: Output::ResultArray,
    };
    pin!(search.start(host, budget, heap, None)).await
}

/// Start the intrinsic exec or test method.
pub async fn method<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = call.receiver else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    let output = if method == RegExpMethod::Test {
        Output::Boolean
    } else if method == RegExpMethod::Exec {
        // The brand check precedes conversion of the input.
        if !matches!(heap.kind(id)?, ObjectKind::RegExp { .. }) {
            return Ok(CallStep::Complete(TYPE_ERROR));
        }
        Output::ResultArray
    } else {
        return Err(Fault::InvalidState);
    };
    let value = call.arg(0);
    let step = pin!(jillclimb_regexp_steps::begin(
        host,
        budget,
        heap,
        Op::Text(value)
    ))
    .await?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(
            step.map_resume(|state| Resume(After::Convert(Conversion::Input(id, output), state)))
        );
    };
    pin!(input(host, budget, heap, id, output, value)).await
}

/// Continue only after a guest return or throw. A callback may replace
/// "exec", make "lastIndex" read-only or recompile the receiver.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    heap.check_value(value)?;
    match resume.0 {
        After::Get(search) => pin!(search.start(host, budget, heap, Some(value))).await,
        After::Result(output) => Ok(CallStep::Complete(output.result(value))),
        After::Convert(next, state) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                state,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|state| Resume(After::Convert(next, state))));
            };
            match next {
                Conversion::Input(id, output) => {
                    pin!(input(host, budget, heap, id, output, value)).await
                }
                Conversion::Index(search) => {
                    // Use the primitive result of the original read and the
                    // current writability and matcher. Never reread "exec".
                    let mut last = LastIndex::get(host, budget, heap, search.id)?;
                    last.value = value;
                    Ok(CallStep::Complete(
                        pin!(search.run(host, budget, heap, last)).await?,
                    ))
                }
            }
        }
    }
}

async fn input<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    output: Output,
    input: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    // Intrinsic exec never gets the receiver's "exec" property.
    let hook = match output {
        Output::Boolean => None,
        Output::ResultArray => Some(Value::Undefined),
    };
    let search = Search { id, input, output };
    pin!(search.start(host, budget, heap, hook)).await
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
    immediate(pin!(begin(host, budget, heap, id, input)).await?)
}

/// Native exec checks internal slots before coercion and never looks up "exec".
/// Test coerces its argument before the dynamic lookup.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    action: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    immediate(pin!(method(host, budget, heap, action, call)).await?)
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
    if custom(heap, value)?.is_some() {
        return Err(Fault::Unsupported);
    }
    Ok(())
}

fn custom<H>(heap: &Heap<H>, value: Value) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(id) = value else {
        return Ok(None);
    };
    let kind = heap.kind(id)?;
    if !kind.is_callable() {
        return Ok(None);
    }
    // A different realm's intrinsic must run in its own realm.
    if kind == ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Exec))
        && heap.realm_of(id)? == heap.realm()
    {
        return Ok(None);
    }
    Ok(Some(id))
}
