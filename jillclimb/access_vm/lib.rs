//! Property references, assignment and object literals for the interpreter.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Set};
use bigint_store::{BigIntHost, BigInts};
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use coerce::{Text, to_property_key};
use descriptor_value::normalize_length;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::Descriptor;
use value::{PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Resolve a compound assignment key before reading. Plain assignment
/// converts its key after evaluating the right-hand side.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    ResolveKey,
    Get,
    Set {
        value: Value,
        strict: bool,
    },
    /// Own data definition bypasses any inherited setter.
    Define(Value),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Reference, primitive::Resume),
    Getter,
    Setter(Value),
}

#[derive(Clone, Copy, Debug)]
struct Reference {
    receiver: Value,
    action: Action,
}

impl Reference {
    const fn invalid(self) -> bool {
        matches!(self.receiver, Value::Undefined | Value::Null)
            || (matches!(self.action, Action::Define(_))
                && !matches!(self.receiver, Value::Object(_)))
    }

    async fn converted<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
        step: CallStep<primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let CallStep::Complete(BuiltinStep::Return(mut key)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        if let Value::BigInt(id) = key {
            let integer = integers.get(id)?;
            key =
                Value::String(pin!(bigint_format::format(host, budget, heap, integer, 10)).await?);
        }
        pin!(self.primitive(host, budget, heap, key)).await
    }

    async fn primitive<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if self.invalid() {
            return Ok(CallStep::Complete(TYPE_ERROR));
        }
        if matches!(self.action, Action::Get) && !matches!(key, Value::Symbol(_) | Value::String(_))
        {
            budget.charge(host, Resource::Fuel, 1)?;
            let text = Text::new(key)?.ok_or(Fault::InvalidState)?;
            let name = text.inline().ok_or(Fault::InvalidState)?;
            let got = pin!(access::named_v(host, budget, heap, self.receiver, name)).await?;
            return Ok(getter(self.receiver, got));
        }
        let key = pin!(to_property_key(host, budget, heap, key)).await?;
        pin!(resolved(
            host,
            budget,
            heap,
            self.receiver,
            key,
            self.action
        ))
        .await
    }

    async fn immediate<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: Value,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // TODO(anp) retire the direct-only helpers when their callers can
        // suspend for a guest call and supply a realm integer store.
        let CallStep::Complete(done) = pin!(self.primitive(host, budget, heap, key)).await? else {
            return Err(Fault::Unsupported);
        };
        Ok(done)
    }
}

/// Require an object-coercible receiver before any observable key conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    receiver: Value,
    key: Value,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.check(host)?;
    let reference = Reference { receiver, action };
    if reference.invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let step = pin!(primitive::begin(host, budget, heap, key, Hint::String)).await?;
    pin!(reference.converted(host, budget, heap, integers, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if let Phase::Key(reference, state) = resume.0 {
        let step = pin!(primitive::resume(host, budget, heap, state, result)).await?;
        return pin!(reference.converted(host, budget, heap, integers, step)).await;
    }
    resume_resolved(host, budget, heap, resume, result)
}

pub fn resume_resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let value = match resume.0 {
        Phase::Getter => value,
        Phase::Setter(assigned) => assigned,
        Phase::Key(..) => return Err(Fault::InvalidState),
    };
    Ok(CallStep::Complete(BuiltinStep::Return(value)))
}

const fn getter(receiver: Value, result: Option<Get>) -> CallStep<Resume> {
    match result {
        None => CallStep::Complete(TYPE_ERROR),
        Some(Get::Value(value)) => CallStep::Complete(BuiltinStep::Return(value)),
        Some(Get::Getter(callee)) => CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume: Resume(Phase::Getter),
        },
    }
}

/// Operate on an already-converted key. Getter and setter calls always
/// receive the original receiver, even when it is a primitive value.
pub async fn resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: PropertyKey,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if (Reference { receiver, action }).invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let (value, strict, decision) = match action {
        Action::ResolveKey => {
            let value = match key {
                PropertyKey::String(id) => Value::String(id),
                PropertyKey::Symbol(id) => Value::Symbol(id),
            };
            heap.check_value(value)?;
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        }
        Action::Get => {
            let got = pin!(access::get_v(host, budget, heap, receiver, key)).await?;
            return Ok(getter(receiver, got));
        }
        Action::Set { value, strict } => {
            let decision = pin!(access::prepare_set_v(
                host, budget, heap, receiver, key, value
            ))
            .await?
            .ok_or(Fault::InvalidState)?;
            (value, strict, decision)
        }
        Action::Define(value) => {
            let Value::Object(object) = receiver else {
                return Err(Fault::InvalidState);
            };
            let decision = Set::Define {
                object,
                descriptor: Descriptor::data(value).into(),
                create: heap.own(host, budget, object, key)?.is_none(),
            };
            (value, true, decision)
        }
    };
    let written = match decision {
        Set::Reject => false,
        Set::Setter(callee) => {
            return Ok(CallStep::Call {
                callee,
                receiver,
                args: Arguments::One(value),
                resume: Resume(Phase::Setter(value)),
            });
        }
        Set::Define {
            object,
            mut descriptor,
            create,
        } => {
            if let Some(error) = normalize_length(host, budget, heap, object, key, &mut descriptor)?
            {
                return Ok(CallStep::Complete(BuiltinStep::Error(error)));
            }
            if create {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
            }
            heap.define(host, budget, object, key, descriptor)?
        }
    };
    Ok(assigned(written, value, strict))
}

const fn assigned(written: bool, value: Value, strict: bool) -> CallStep<Resume> {
    CallStep::Complete(if !written && strict {
        TYPE_ERROR
    } else {
        BuiltinStep::Return(value)
    })
}

pub async fn resolve_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(
        Reference {
            receiver,
            action: Action::ResolveKey
        }
        .immediate(host, budget, heap, key)
    )
    .await
}

pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(
        Reference {
            receiver,
            action: Action::Get
        }
        .immediate(host, budget, heap, key)
    )
    .await
}

pub async fn set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
    value: Value,
    strict: bool,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(
        Reference {
            receiver,
            action: Action::Set { value, strict }
        }
        .immediate(host, budget, heap, key)
    )
    .await
}

pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: Value,
    value: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(
        Reference {
            receiver,
            action: Action::Define(value)
        }
        .immediate(host, budget, heap, key)
    )
    .await
}

pub async fn new_object<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    create(
        host,
        budget,
        heap,
        ObjectKind::Ordinary,
        Intrinsic::ObjectPrototype,
    )
    .await
}

pub async fn new_array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    create(
        host,
        budget,
        heap,
        ObjectKind::Array {
            length: 0,
            writable: true,
        },
        Intrinsic::ArrayPrototype,
    )
    .await
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: ObjectKind,
    prototype: Intrinsic,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(prototype)?;
    heap.reserve(host, budget, 1, 0).await?;
    let mut batch = heap.batch();
    let id = batch.create_object(host, budget, kind, Some(prototype))?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(id)))
}
