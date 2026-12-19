//! `RegExp` execution with explicit, resumable match storage.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Builtin, RegExpMethod};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_get::immediate;
use jillclimb_regexp_history::History;
use jillclimb_regexp_instance::{MatchIndex, PatternSource, read};
use jillclimb_regexp_result::Found;
use jillclimb_regexp_steps::{NumberResume, Op, suspend};
use jillclimb_value::{ObjectId, StringId, Value};

pub use jillclimb_regexp_stack::{
    Match, MatchAccess, MatchFrame, MatchHost, MatchStack, RegExpAccess,
};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// A guest frame awaiting a getter, an override, or primitive conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<After>);

#[derive(Clone, Copy, Debug)]
enum After {
    Get(Search),
    Result(Output),
    Input(ObjectId, Output, jillclimb_regexp_steps::Resume),
    Index(Search, NumberResume),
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
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let next = pin!(self.lookup(host, budget, heap, hook)).await;
        match next {
            Ok(Next::Guest(step)) => Ok(step),
            Ok(Next::Ready(search, last)) => pin!(search.run(host, budget, heap, last))
                .await
                .map(CallStep::Complete),
            Err(fault) => Err(fault),
        }
    }

    // Retire lookup and conversion scratch before entering the matcher.
    async fn lookup<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        hook: Option<Value>,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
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
                return suspend(heap, step, Resume, |()| After::Get(self)).map(Next::Guest);
            };
            value
        };
        if let Some(callee) = custom(heap, value)? {
            // A guest override can retain its string argument.
            let input = pin!(jillclimb_coerce::to_string(host, budget, heap, self.input))
                .await?
                .ok_or(Fault::InvalidState)?;
            return Ok(Next::Guest(CallStep::Call {
                callee,
                receiver: Value::Object(self.id),
                args: Arguments::One(Value::String(input)),
                resume: Resume(heap.suspend_getter(After::Result(self.output))?),
            }));
        }
        // A non-callable override falls back to RegExpBuiltinExec.
        if !matches!(heap.kind(self.id)?, ObjectKind::RegExp { .. }) {
            return Ok(Next::Guest(CallStep::Complete(TYPE_ERROR)));
        }
        let mut last = MatchIndex::get(host, budget, heap, self.id)?;
        if let Value::Object(_) = last.index().value {
            let step = pin!(jillclimb_regexp_steps::number(
                host,
                budget,
                heap,
                last.index().value,
                None
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return suspend(heap, step, Resume, |p| After::Index(self, p)).map(Next::Guest);
            };
            last.converted(value);
        }
        Ok(Next::Ready(self, last))
    }

    /// Require an actual instance even when "exec" is absent or non-callable.
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        last: MatchIndex,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let Self { id, input, .. } = self;
        let ObjectKind::RegExp { source, flags, .. } = heap.kind(id)? else {
            return Ok(TYPE_ERROR);
        };
        // Coercion is observable even if neither g nor y is set.
        let Some(index) = last.index().length(host, budget, heap)? else {
            return Ok(TYPE_ERROR);
        };
        let original = PatternSource::original(heap, source, flags)?;
        let key = last.index().key();
        let finished = {
            let mut slots = None;
            let prepared = match pin!(original.reserve(host, budget, &mut slots)).await {
                Ok(prepared) => prepared,
                Err(error) => return Err(error),
            };
            let (pattern, guard) = match pin!(prepared.parse_original(host)).await {
                Ok(parsed) => parsed,
                Err(error) => return Err(Fault::widen(error)),
            };
            let update = pattern.flags().global() || pattern.flags().sticky();
            let mut stack = MatchStack::new(host, guard)?;
            let result = pin!(Found::search(host, &mut stack, heap, input, pattern, index)).await;
            let found = match result {
                Ok(found) => found,
                Err(fault) => return Err(fault),
            };
            match pin!(self.finish(host, found, update, last)).await {
                Ok(finished) => finished,
                Err(fault) => return Err(fault),
            }
        };
        // Host storage destruction may request cancellation. Publish only
        // after both match frames and pattern slots have been released.
        budget.check(host)?;
        match finished {
            Finished::ReadOnly => Ok(TYPE_ERROR),
            Finished::Scalar(value, next, history) => {
                drop(finished);
                if history.is_some() || next.is_some() {
                    let write = next.map(|end| (id, key, Value::Number(f64::from(end))));
                    heap.batch()
                        .commit_regexp(host, budget, history.as_ref(), write, None)?;
                }
                Ok(BuiltinStep::Return(value))
            }
            Finished::Pending(pending) => Ok(BuiltinStep::Return(Value::Object(
                pending.commit(host, budget)?,
            ))),
        }
    }
    // Interpret the native result only after input formatting and matching
    // have returned. The pending transaction outlives the match stack.
    async fn finish<'h, H>(
        self,
        host: &H,
        result: Option<Found<'h, '_, '_, H>>,
        update: bool,
        last: MatchIndex,
    ) -> Result<Finished<'h, H>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let Self { id, output, .. } = self;
        Ok(match result {
            _ if update && !last.index().writable() => Finished::ReadOnly,
            None => {
                let value = match output {
                    Output::ResultArray => Value::Null,
                    Output::Boolean => Value::Boolean(false),
                };
                Finished::Scalar(value, update.then_some(0), None)
            }
            Some(mut matched) => match output {
                Output::Boolean => {
                    let history = matched.history(host, id)?;
                    let end = matched.range().end;
                    let end = u32::try_from(end).map_err(|_| Fault::Overflow)?;
                    Finished::Scalar(Value::Boolean(true), update.then_some(end), history)
                }
                Output::ResultArray => Finished::Pending(pin!(matched.prepare(host, last)).await?),
            },
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Output {
    ResultArray,
    Boolean,
}

impl Output {
    // Intrinsic exec never gets the receiver's "exec" property.
    const fn hook(self) -> Option<Value> {
        match self {
            Self::Boolean => None,
            Self::ResultArray => Some(Value::Undefined),
        }
    }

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

enum Next {
    Ready(Search, MatchIndex),
    Guest(CallStep<Resume>),
}

enum Finished<'a, H: HeapHost> {
    Pending(jillclimb_regexp_result::Pending<'a, H>),
    Scalar(Value, Option<u32>, Option<History>),
    ReadOnly,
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let next = pin!(prepare_input(host, budget, heap, method, call)).await;
    match next {
        Ok(Next::Ready(search, last)) => pin!(search.run(host, budget, heap, last))
            .await
            .map(CallStep::Complete),
        Ok(Next::Guest(step)) => Ok(step),
        Err(fault) => Err(fault),
    }
}

async fn prepare_input<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<Next, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = call.receiver else {
        return Ok(Next::Guest(CallStep::Complete(TYPE_ERROR)));
    };
    let output = if method == RegExpMethod::Test {
        Output::Boolean
    } else if method == RegExpMethod::Exec {
        // The brand check precedes conversion of the input.
        if !matches!(heap.kind(id)?, ObjectKind::RegExp { .. }) {
            return Ok(Next::Guest(CallStep::Complete(TYPE_ERROR)));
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
        return suspend(heap, step, Resume, |p| After::Input(id, output, p)).map(Next::Guest);
    };
    let search = Search {
        id,
        input: value,
        output,
    };
    pin!(search.lookup(host, budget, heap, output.hook())).await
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let after = resume.0.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            heap.check_value(error)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(error)));
        }
    };
    heap.check_value(value)?;
    match after {
        After::Get(search) => pin!(search.start(host, budget, heap, Some(value))).await,
        After::Result(output) => Ok(CallStep::Complete(output.result(value))),
        After::Input(id, output, state) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                state,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return suspend(heap, step, Resume, |p| After::Input(id, output, p));
            };
            let search = Search {
                id,
                input: value,
                output,
            };
            pin!(search.start(host, budget, heap, output.hook())).await
        }
        After::Index(search, state) => {
            let step = pin!(jillclimb_regexp_steps::number(
                host,
                budget,
                heap,
                value,
                Some(state)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return suspend(heap, step, Resume, |p| After::Index(search, p));
            };
            // Use the primitive result of the original read and the
            // current writability and matcher. Never reread "exec".
            let mut last = MatchIndex::get(host, budget, heap, search.id)?;
            last.converted(value);
            Ok(CallStep::Complete(
                pin!(search.run(host, budget, heap, last)).await?,
            ))
        }
    }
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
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
