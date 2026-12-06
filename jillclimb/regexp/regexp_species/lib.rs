//! Matcher construction for the `matchAll` and split symbol methods.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Fault, Resource};
use regexp_host::PatternHost;
use regexp_index::Modes;
use regexp_instance::constructor;
use regexp_steps::Op;
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Debug)]
pub enum Constructed {
    /// A new matcher and the iteration modes of the original flags string.
    Matcher(ObjectId, Modes),
    Abrupt(BuiltinStep),
}

/// Species and flags have been read. Nothing can observe a second lookup
/// when a caller stages the arguments or resumes after constructing.
#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub receiver: ObjectId,
    pub constructor: ObjectId,
    pub flags: StringId,
    pub modes: Modes,
}

impl Request {
    pub const fn forward<R>(self, resume: R) -> CallStep<R>
    where
        R: Copy,
    {
        CallStep::Forward {
            callee: self.constructor,
            receiver: Value::Undefined,
            new_target: Some(self.constructor),
            args: Source::Values(Arguments::Two([
                Value::Object(self.receiver),
                Value::String(self.flags),
            ])),
            resume,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Ready(Request),
    Other(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    receiver: ObjectId,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Constructor,
    Species,
    Flags(ObjectId, regexp_steps::Resume),
}

fn selection<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    match access::named(host, budget, heap, receiver, &b"constructor".map(u16::from))? {
        Get::Getter(callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(receiver),
            args: Arguments::None,
            resume: Resume {
                receiver,
                after: After::Constructor,
            },
        }),
        Get::Value(value) => from_constructor(host, budget, heap, receiver, value),
    }
}

fn from_constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined) {
        return Ok(CallStep::Complete(BuiltinStep::Return(value)));
    }
    let Value::Object(ctor) = value else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species)?);
    match access::get(host, budget, heap, ctor, key)? {
        Get::Value(value) => Ok(CallStep::Complete(BuiltinStep::Return(value))),
        Get::Getter(callee) => {
            if matches!(
                heap.kind(callee)?,
                ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Species))
            ) {
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(ctor))));
            }
            Ok(CallStep::Call {
                callee,
                receiver: Value::Object(ctor),
                args: Arguments::None,
                resume: Resume {
                    receiver,
                    after: After::Species,
                },
            })
        }
    }
}

/// Without program metadata a direct caller cannot classify a guest
/// function or walk a bound target. Defer both to the VM before reading flags.
pub fn check_inert<H>(
    _budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let kind = heap.kind(id)?;
    if matches!(
        kind,
        ObjectKind::Function { .. } | ObjectKind::BoundFunction { .. }
    ) {
        return Err(Fault::Unsupported);
    }
    Ok(matches!(kind, ObjectKind::Builtin(method) if method.is_constructor()))
}

fn selected<H>(
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined | Value::Null) {
        return Ok(Some(heap.intrinsic(Intrinsic::RegExp)?));
    }
    if let Value::Object(id) = value
        && check(budget, heap, id)?
    {
        return Ok(Some(id));
    }
    Ok(None)
}

/// Native split uses only the constructor and keeps flags in temporary storage.
pub fn species<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = selection(host, budget, heap, receiver)?;
    budget.check(host)?;
    match regexp_get::immediate(step)? {
        BuiltinStep::Return(value) => selected(budget, heap, value, check_inert),
        BuiltinStep::Error(ErrorKind::Type) => Ok(None),
        BuiltinStep::Throw(_) | BuiltinStep::Error(_) => Err(Fault::InvalidState),
    }
}

pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
) -> impl Future<Output = Result<Step, Fault<H::Error>>>
where
    H: HeapHost,
{
    begin_with(host, budget, heap, receiver, check_inert)
}

pub async fn begin_with<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = selection(host, budget, heap, receiver)?;
    pin!(prepare(host, budget, heap, receiver, step, check)).await
}

pub fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<Step, Fault<H::Error>>>
where
    H: HeapHost,
{
    resume_with(host, budget, heap, state, result, check_inert)
}

pub async fn resume_with<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(Step::Other(CallStep::Complete(BuiltinStep::Throw(error)))),
    };
    heap.check_value(value)?;
    let receiver = state.receiver;
    let selection = match state.after {
        After::Constructor => from_constructor(host, budget, heap, receiver, value)?,
        After::Species => CallStep::Complete(BuiltinStep::Return(value)),
        After::Flags(ctor, pending) => {
            let step = pin!(regexp_steps::resume(host, budget, heap, pending, Ok(value))).await?;
            return finish(host, budget, heap, receiver, ctor, step);
        }
    };
    pin!(prepare(host, budget, heap, receiver, selection, check)).await
}

async fn prepare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    selection: CallStep<Resume>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let CallStep::Complete(BuiltinStep::Return(value)) = selection else {
        return Ok(Step::Other(selection));
    };
    let target = selected(budget, heap, value, check)?;
    budget.check(host)?;
    let Some(ctor) = target else {
        return Ok(Step::Other(CallStep::Complete(TYPE_ERROR)));
    };
    let step = pin!(regexp_steps::begin(host, budget, heap, Op::Flags(receiver))).await?;
    finish(host, budget, heap, receiver, ctor, step)
}

fn finish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    constructor: ObjectId,
    step: CallStep<regexp_steps::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Other(step.map_resume(|pending| Resume {
            receiver,
            after: After::Flags(constructor, pending),
        })));
    };
    let Value::String(flags) = value else {
        return Err(Fault::InvalidState);
    };
    let modes = Modes::scan(host, budget, heap.string(flags)?)?;
    Ok(Step::Ready(Request {
        receiver,
        constructor,
        flags,
        modes,
    }))
}

/// `SpeciesConstructor` precedes the observable flags read. Splitting adds
/// the sticky flag without altering the receiver or its original flags.
pub async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    force_sticky: bool,
) -> Result<Constructed, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    let request = match pin!(begin(host, budget, heap, receiver)).await? {
        Step::Ready(request) => request,
        Step::Other(step) => return Ok(Constructed::Abrupt(regexp_get::immediate(step)?)),
    };
    let Request {
        constructor: target,
        mut flags,
        modes,
        ..
    } = request;
    if force_sticky && !modes.sticky {
        flags = pin!(with_sticky(host, budget, heap, flags)).await?;
    }
    // Direct callers handle only the intrinsic. Other requests use forward.
    if !matches!(
        heap.kind(target)?,
        ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor))
    ) {
        return Err(Fault::Unsupported);
    }
    let args = [Value::Object(receiver), Value::String(flags)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &args,
    };
    match pin!(constructor(host, budget, heap, call)).await? {
        BuiltinStep::Return(Value::Object(matcher)) => Ok(Constructed::Matcher(matcher, modes)),
        BuiltinStep::Return(_) => Err(Fault::InvalidState),
        abrupt @ (BuiltinStep::Error(_) | BuiltinStep::Throw(_)) => Ok(Constructed::Abrupt(abrupt)),
    }
}

pub async fn with_sticky<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    flags: StringId,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let len = heap
        .string(flags)?
        .len()
        .checked_add(1)
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, len)).await?;
    heap.create_string(host, budget, len, |strings, output, budget| {
        let input = strings.get(flags).ok_or(Fault::InvalidState)?;
        let (last, rest) = output.split_last_mut().ok_or(Fault::Capacity)?;
        if rest.len() != input.len() {
            return Err(Fault::InvalidState);
        }
        for (slot, &unit) in rest.iter_mut().zip(input) {
            budget.charge(host, Resource::Fuel, 1)?;
            *slot = unit;
        }
        *last = u16::from(b'y');
        Ok(len)
    })
}
