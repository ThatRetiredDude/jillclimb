//! Matcher construction for the `matchAll` and split symbol methods.

#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind, Source};
use jillclimb_coerce::{Text, to_number};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_regexp_host::PatternAccess;
use jillclimb_regexp_index::Modes;
use jillclimb_regexp_instance::{IntrinsicClone, LastIndex, Rejection, read};
use jillclimb_regexp_steps::Op;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const CONSTRUCTOR: &[u8; 11] = b"constructor";

/// The matcher ID is only valid while its batch is live. Keep both private
/// so neither a discarded clone nor a failed index conversion can leak it.
/// Publication uses the same cancellation authority and fuel account.
#[must_use]
pub struct PendingMatcher<'h, H: HeapHost> {
    host: &'h H,
    budget: &'h mut Budget,
    batch: Batch<'h, H>,
    receiver: ObjectId,
    matcher: ObjectId,
    modes: Modes,
}

impl<'h, H: HeapHost> PendingMatcher<'h, H> {
    /// `SpeciesConstructor` precedes the observable flags read. Splitting adds
    /// the sticky flag without altering the receiver or its original flags.
    pub async fn new(
        host: &'h H,
        budget: &'h mut Budget,
        heap: &'h mut Heap<H>,
        receiver: ObjectId,
        force_sticky: bool,
    ) -> Result<Result<Self, Rejection>, Fault<H::Error>>
    where
        H: PatternAccess<PatternError = <H as Host>::Error>,
    {
        // Nested resumable flag getters add an entire guest lookup path
        // to the native stack. Interceptions exit to the guest frame stack.
        let Some(target) = species(host, budget, heap, receiver)? else {
            return Ok(Err(Rejection::Type));
        };
        let Some(text) = jillclimb_regexp_get::native_flags(host, budget, heap, receiver)? else {
            return Ok(Err(Rejection::Type));
        };
        let modes = Modes::scan(host, budget, text.units()?)?;
        let clone = IntrinsicClone::read(host, budget, text.heap(), receiver, target)?;
        let (mut batch, mut flags) = pin!(text.intern(host, budget)).await?;
        if force_sticky && !modes.sticky {
            flags = pin!(with_sticky(host, budget, &mut batch, flags)).await?;
        }
        let result = pin!(clone.initialize(host, budget, &mut batch, flags)).await?;
        Ok(result.map(|matcher| Self {
            host,
            budget,
            batch,
            receiver,
            matcher,
            modes,
        }))
    }

    pub const fn modes(&self) -> Modes {
        self.modes
    }

    /// Publish the iterator, its matcher, and the initial index together.
    pub fn commit(
        mut self,
        subject: &Text,
    ) -> Result<Result<ObjectId, Rejection>, Fault<H::Error>> {
        let (host, budget) = (self.host, self.budget);
        let value = read(
            host,
            budget,
            &self.batch,
            self.receiver,
            &b"lastIndex".map(u16::from),
        )?;
        let Some(start) = to_number(host, budget, &self.batch, value)? else {
            return Ok(Err(Rejection::Type));
        };
        let value = Value::Number(Length::from_number(start).number());
        let last = LastIndex::get(host, budget, &self.batch, self.matcher)?;
        if !last.writable() {
            return Ok(Err(Rejection::Type));
        }
        let input = subject.intern(host, budget, &mut self.batch)?;
        let result = install(
            host,
            budget,
            &mut self.batch,
            self.matcher,
            input,
            self.modes,
        )?;
        self.batch
            .commit_set(host, budget, self.matcher, last.key(), value)?;
        Ok(Ok(result))
    }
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
    Flags(ObjectId, jillclimb_regexp_steps::Resume),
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
    let step = jillclimb_proxy_trap::read_key(host, budget, heap, ctor, key, value)?;
    if let CallStep::Call { callee, .. } = step
        && heap.kind(callee)? == ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Species))
    {
        return Ok(CallStep::Complete(BuiltinStep::Return(value)));
    }
    Ok(step.map_resume(|()| Resume {
        receiver,
        after: After::Species,
    }))
}

/// Without program metadata a direct caller cannot classify a guest
/// function or walk a bound target. Defer them and proxies to the VM
/// before reading flags.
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
        ObjectKind::Function { .. } | ObjectKind::BoundFunction { .. } | ObjectKind::Proxy { .. }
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

/// Resolve a species without calling the guest. Both native clones use this path.
pub fn species<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Get::Value(value) =
        jillclimb_access::named(host, budget, heap, receiver, &CONSTRUCTOR.map(u16::from))?
    else {
        return Err(Fault::Unsupported);
    };
    let step = from_constructor(host, budget, heap, receiver, value)?;
    budget.check(host)?;
    match jillclimb_regexp_get::immediate(step)? {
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
    budget.charge_fuel(host, 1).await?;
    let key = CONSTRUCTOR.map(u16::from);
    let read = pin!(jillclimb_proxy_trap::read_named(
        host, budget, heap, receiver, &key
    ))
    .await?;
    let CallStep::Complete(BuiltinStep::Return(value)) = read else {
        return Ok(Step::Other(read.map_resume(|()| Resume {
            receiver,
            after: After::Constructor,
        })));
    };
    let step = from_constructor(host, budget, heap, receiver, value)?;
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
    budget.charge_fuel(host, 1).await?;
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
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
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
    let step = pin!(jillclimb_regexp_steps::begin(
        host,
        budget,
        heap,
        Op::Flags(receiver)
    ))
    .await?;
    finish(host, budget, heap, receiver, ctor, step)
}

fn finish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    constructor: ObjectId,
    step: CallStep<jillclimb_regexp_steps::Resume>,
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
    let capture = jillclimb_heap::RegExpIteration {
        regexp,
        input,
        global: modes.global,
        unicode: modes.unicode,
    };
    let prototype = heap.intrinsic(Intrinsic::RegExpStringIteratorPrototype)?;
    heap.create_regexp_iterator(host, budget, capture, Some(prototype))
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
