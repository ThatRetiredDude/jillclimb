//! ECMA-262 `SetterThatIgnoresPrototypeProperties` on the guest frame stack.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{CallStep, ErrorKind};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::{Builtin, ErrorMethod, IteratorMethod, Key};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::Descriptor;
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

/// Only the intrinsic accessors using this algorithm can select a home and key.
#[derive(Clone, Copy)]
pub enum Setter {
    IteratorConstructor(Value),
    IteratorTag(Value),
    ErrorStack(StringId),
}

impl Setter {
    pub const fn iterator(method: IteratorMethod, value: Value) -> Option<Self> {
        if matches!(method, IteratorMethod::SetConstructor) {
            Some(Self::IteratorConstructor(value))
        } else if matches!(method, IteratorMethod::SetToStringTag) {
            Some(Self::IteratorTag(value))
        } else {
            None
        }
    }

    const fn value(self) -> Value {
        match self {
            Self::IteratorConstructor(value) | Self::IteratorTag(value) => value,
            Self::ErrorStack(text) => Value::String(text),
        }
    }

    const fn builtin(self) -> Builtin {
        match self {
            Self::IteratorConstructor(_) => Builtin::Iterator(IteratorMethod::SetConstructor),
            Self::IteratorTag(_) => Builtin::Iterator(IteratorMethod::SetToStringTag),
            Self::ErrorStack(_) => Builtin::Error(ErrorMethod::SetStack),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let next = self.0.enter(heap)?;
        heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(thrown) => return Ok(Complete(Throw(thrown))),
        };
        match (next, value) {
            (Next::Write, Value::Boolean(true)) => Ok(DONE),
            (Next::Write, Value::Boolean(false)) => Ok(TYPE),
            (Next::Own(write), value) => {
                if jillclimb_proxy_trap::attributes(host, budget, heap, value)?.is_some() {
                    return write.set(heap);
                }
                let resume = Self(heap.suspend_getter(Next::Write)?);
                pin!(jillclimb_descriptor_value::request(
                    host,
                    budget,
                    heap,
                    write.receiver,
                    write.key,
                    Descriptor::data(write.value).into(),
                    resume
                ))
                .await
            }
            _ => Err(Fault::InvalidState),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Own(Write),
    Write,
}

#[derive(Clone, Copy, Debug)]
struct Write {
    receiver: ObjectId,
    key: PropertyKey,
    value: Value,
}

impl Write {
    fn set<H>(self, heap: &mut Heap<H>) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let resume = Resume(heap.suspend_getter(Next::Write)?);
        jillclimb_proxy_trap::reflect(
            heap,
            self.receiver,
            Reflect::Set {
                key: self.key.into(),
                receiver: None,
                value: self.value,
            },
            resume,
        )
    }
}

/// The function's intrinsic identity supplies the home and key even when
/// guest code has detached the setter or replaced the public property.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    setter: Setter,
    this: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let definition = setter.builtin().definition();
    let receiver = if let Value::Object(id) = this
        && id != heap.intrinsic(definition.owner)?
    {
        id
    } else {
        let reason = match this {
            Value::Undefined => "setter received undefined as 'this'",
            Value::Null => "setter received null as 'this'",
            Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => "setter requires an object receiver",
            Value::Object(_) => match setter {
                Setter::IteratorConstructor(_) => {
                    "cannot replace Iterator.prototype.constructor through its setter"
                }
                Setter::IteratorTag(_) => {
                    "cannot replace Iterator.prototype[Symbol.toStringTag] through its setter"
                }
                Setter::ErrorStack(_) => "cannot replace Error.prototype.stack through its setter",
            },
        };
        let error = pin!(Diagnostic::Type(reason).create(host, budget, heap)).await?;
        return Ok(Complete(Throw(Value::Object(error))));
    };
    let key = match definition.key {
        Key::String(name) => PropertyKey::String(
            pin!(jillclimb_coerce::ascii_string(
                host,
                budget,
                heap,
                name.as_bytes()
            ))
            .await?,
        ),
        Key::Symbol(symbol) => PropertyKey::Symbol(heap.well_known(symbol)?),
    };
    let write = Write {
        receiver,
        key,
        value: setter.value(),
    };
    if jillclimb_descriptor_value::requires_dispatch(heap.kind(receiver)?) {
        let resume = Resume(heap.suspend_getter(Next::Own(write))?);
        return jillclimb_proxy_trap::own_attributes(heap, receiver, key, resume);
    }
    if heap.own(host, budget, receiver, key)?.is_some() {
        return write.set(heap);
    }
    let result = pin!(jillclimb_descriptor_value::apply(
        host,
        budget,
        heap,
        receiver,
        key,
        Descriptor::data(write.value).into()
    ))
    .await?;
    Ok(Complete(result.required(Value::Undefined)))
}
