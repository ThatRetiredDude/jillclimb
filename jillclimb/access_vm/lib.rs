//! Property references, assignment and object literals for the interpreter.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Set};
use bigint_store::{BigIntHost, BigInts};
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::Descriptor;
use to_object::to_object_in;
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Resolve a compound assignment key before reading. Plain assignment
/// converts its key after evaluating the right-hand side.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// Convert a key on its own. Compound references check their base
    /// before this step. Computed definitions have no base to check.
    ResolveKey,
    Get,
    Delete {
        strict: bool,
    },
    Set {
        value: Value,
        strict: bool,
    },
    /// Look up the key on this base, preserving a distinct receiver.
    GetFrom(ObjectId),
    /// Start [[Set]] on this base. Any resulting own property belongs to
    /// the receiver, and setters receive it even if it is nullish.
    SetFrom {
        base: ObjectId,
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
    Define {
        value: Value,
        strict: bool,
        next: property_definition::Resume,
    },
}

#[derive(Clone, Copy, Debug)]
struct Reference {
    receiver: Value,
    action: Action,
}

impl Reference {
    const fn base(self) -> Value {
        match self.action {
            Action::GetFrom(id) | Action::SetFrom { base: id, .. } => Value::Object(id),
            Action::ResolveKey
            | Action::Get
            | Action::Delete { .. }
            | Action::Set { .. }
            | Action::Define(_) => self.receiver,
        }
    }

    const fn invalid(self) -> bool {
        match self.action {
            Action::ResolveKey | Action::GetFrom(_) | Action::SetFrom { .. } => false,
            Action::Get | Action::Delete { .. } | Action::Set { .. } => {
                matches!(self.receiver, Value::Undefined | Value::Null)
            }
            Action::Define(_) => !matches!(self.receiver, Value::Object(_)),
        }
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
        let CallStep::Complete(BuiltinStep::Return(key)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        if let Value::BigInt(id) = key {
            let integer = integers.get(id)?;
            let capacity = bigint_format::capacity(integer, 10)?;
            return pin!(self.staged(host, budget, heap, capacity, |budget, heap| {
                bigint_format::format_in(host, budget, heap, integer, 10)
            }))
            .await;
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
        let key = match key {
            Value::String(id) => PropertyKey::String(id),
            Value::Symbol(id) => PropertyKey::Symbol(id),
            Value::Null
            | Value::Undefined
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::BigInt(_)
            | Value::Object(_) => {
                budget.charge(host, Resource::Fuel, 1)?;
                let text = Text::new(key)?.ok_or(Fault::InvalidState)?;
                let name = text.inline().ok_or(Fault::InvalidState)?;
                return pin!(self.spelling(host, budget, heap, name)).await;
            }
        };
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

    async fn spelling<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: &[u16],
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(self.action, Action::Get | Action::GetFrom(_)) {
            let got = pin!(access::named_v(host, budget, heap, self.base(), name)).await?;
            return Ok(getter(self.receiver, got));
        }
        if let Some(id) = heap.find(host, budget, name)? {
            return pin!(resolved(
                host,
                budget,
                heap,
                self.receiver,
                PropertyKey::String(id),
                self.action
            ))
            .await;
        }
        pin!(self.staged(host, budget, heap, name.len(), |budget, heap| {
            heap.intern(host, budget, name)
        }))
        .await
    }

    /// Primitive spellings cannot be "length". Stage the name with either
    /// one final property definition or a temporary wrapper. In all other
    /// cases only existing values, a guest call or the resolved key escape.
    async fn staged<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        units: usize,
        intern: impl FnOnce(&mut Budget, &mut Heap<H>) -> Result<StringId, Fault<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let slots = match self.action {
            Action::ResolveKey | Action::GetFrom(_) => 1,
            Action::Get | Action::Delete { .. } if matches!(self.receiver, Value::Object(_)) => 1,
            Action::Get
            | Action::Delete { .. }
            | Action::Set { .. }
            | Action::SetFrom { .. }
            | Action::Define(_) => 2,
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let name = intern(budget, &mut batch)?;
        let key = PropertyKey::String(name);
        let (value, strict, decision) = match self.action {
            Action::ResolveKey => {
                budget.check(host)?;
                batch.commit();
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::String(name))));
            }
            Action::Get | Action::GetFrom(_) => {
                let target = to_object_in(host, budget, &mut batch, self.base())?
                    .ok_or(Fault::InvalidState)?;
                let got = access::get(host, budget, &batch, target, key)?;
                budget.check(host)?;
                return Ok(getter(self.receiver, Some(got)));
            }
            Action::Delete { strict } => {
                let target = to_object_in(host, budget, &mut batch, self.receiver)?
                    .ok_or(Fault::InvalidState)?;
                let own = batch.own(host, budget, target, key)?;
                budget.check(host)?;
                let deleted = if let Some(desc) = own {
                    // The key of a configurable own property already
                    // exists in the published heap. Release the scratch
                    // name before changing that property.
                    if desc.configurable && matches!(self.receiver, Value::Object(_)) {
                        drop(batch);
                        heap.delete(host, budget, target, key)?
                    } else {
                        desc.configurable
                    }
                } else {
                    true
                };
                return Ok(assigned(deleted, Value::Boolean(deleted), strict));
            }
            Action::Set { value, strict } | Action::SetFrom { value, strict, .. } => {
                let target = to_object_in(host, budget, &mut batch, self.base())?
                    .ok_or(Fault::InvalidState)?;
                let decision =
                    access::prepare_set(host, budget, &batch, target, key, value, self.receiver)?;
                (value, strict, decision)
            }
            Action::Define(value) => {
                let Value::Object(object) = self.receiver else {
                    return Err(Fault::InvalidState);
                };
                let written = batch.commit_define(
                    host,
                    budget,
                    object,
                    key,
                    Descriptor::data(value).into(),
                )?;
                return Ok(assigned(written, value, true));
            }
        };
        budget.check(host)?;
        Ok(match decision {
            Set::Reject => assigned(false, value, strict),
            Set::Setter(callee) => setter(callee, self.receiver, value),
            Set::Define {
                object, descriptor, ..
            } => {
                let written = batch.commit_define(host, budget, object, key, descriptor)?;
                assigned(written, value, strict)
            }
        })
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

/// Reads and writes check the receiver before any observable key conversion.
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
    heap.check_value(reference.base())?;
    heap.check_value(receiver)?;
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
    pin!(resume_resolved(host, budget, heap, resume, result)).await
}

pub async fn resume_resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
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
        Phase::Define {
            value: assigned,
            strict,
            next,
        } => {
            let step = pin!(property_definition::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return definition(step, assigned, strict);
        }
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

const fn setter(callee: ObjectId, receiver: Value, value: Value) -> CallStep<Resume> {
    CallStep::Call {
        callee,
        receiver,
        args: Arguments::One(value),
        resume: Resume(Phase::Setter(value)),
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
    let reference = Reference { receiver, action };
    if reference.invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let (object, update, value, strict) = match action {
        Action::ResolveKey => {
            let value = match key {
                PropertyKey::String(id) => Value::String(id),
                PropertyKey::Symbol(id) => Value::Symbol(id),
            };
            heap.check_value(value)?;
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        }
        Action::Get | Action::GetFrom(_) => {
            heap.check_value(receiver)?;
            let got = pin!(access::get_v(host, budget, heap, reference.base(), key)).await?;
            return Ok(getter(receiver, got));
        }
        Action::Delete { strict } => {
            let deleted = if let Value::Object(id) = receiver {
                heap.delete(host, budget, id, key)?
            } else {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let mut batch = heap.batch();
                let target =
                    to_object_in(host, budget, &mut batch, receiver)?.ok_or(Fault::InvalidState)?;
                batch.delete(host, budget, target, key)?
            };
            return Ok(assigned(deleted, Value::Boolean(deleted), strict));
        }
        Action::Set { value, strict } | Action::SetFrom { value, strict, .. } => {
            let decision = if let Action::SetFrom { base, .. } = action {
                heap.check_value(receiver)?;
                access::prepare_set(host, budget, heap, base, key, value, receiver)?
            } else {
                pin!(access::prepare_set_v(
                    host, budget, heap, receiver, key, value
                ))
                .await?
                .ok_or(Fault::InvalidState)?
            };
            match decision {
                Set::Reject => return Ok(assigned(false, value, strict)),
                Set::Setter(callee) => return Ok(setter(callee, receiver, value)),
                Set::Define {
                    object, descriptor, ..
                } => (object, descriptor, value, strict),
            }
        }
        Action::Define(value) => {
            let Value::Object(object) = receiver else {
                return Err(Fault::InvalidState);
            };
            (object, Descriptor::data(value).into(), value, true)
        }
    };
    let step = pin!(property_definition::partial(
        host, budget, heap, object, key, update
    ))
    .await?;
    definition(step, value, strict)
}

fn definition<E>(
    step: CallStep<property_definition::Resume>,
    value: Value,
    strict: bool,
) -> Result<CallStep<Resume>, Fault<E>> {
    if let CallStep::Complete(BuiltinStep::Return(result)) = step {
        let Value::Boolean(written) = result else {
            return Err(Fault::InvalidState);
        };
        return Ok(assigned(written, value, strict));
    }
    Ok(step.map_resume(|next| {
        Resume(Phase::Define {
            value,
            strict,
            next,
        })
    }))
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
    budget.check(host)?;
    if matches!(receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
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
