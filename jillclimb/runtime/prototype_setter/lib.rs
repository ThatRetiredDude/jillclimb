//! ECMA-262 `SetterThatIgnoresPrototypeProperties` on the guest frame stack.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_descriptor_value::Definition;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{Builtin, ErrorMethod, IteratorMethod, Key, ReflectMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

/// Only the intrinsic accessors using this algorithm can select a home and key.
#[derive(Clone, Copy)]
pub enum Setter {
    IteratorConstructor,
    IteratorTag,
    ErrorStack,
}

impl Setter {
    pub const fn iterator(method: IteratorMethod) -> Option<Self> {
        if matches!(method, IteratorMethod::SetConstructor) {
            Some(Self::IteratorConstructor)
        } else if matches!(method, IteratorMethod::SetToStringTag) {
            Some(Self::IteratorTag)
        } else {
            None
        }
    }

    const fn builtin(self) -> Builtin {
        match self {
            Self::IteratorConstructor => Builtin::Iterator(IteratorMethod::SetConstructor),
            Self::IteratorTag => Builtin::Iterator(IteratorMethod::SetToStringTag),
            Self::ErrorStack => Builtin::Error(ErrorMethod::SetStack),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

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
        budget.charge(host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => value,
            Err(thrown) => return Ok(Complete(Throw(thrown))),
        };
        match (self.0, value) {
            (Next::Write, Value::Boolean(true)) => Ok(DONE),
            (Next::Write, Value::Boolean(false)) => Ok(TYPE),
            (Next::Own(write), Value::Object(_)) => write.set(heap),
            (Next::Own(write), Value::Undefined) => {
                pin!(jillclimb_descriptor_value::request(
                    host,
                    budget,
                    heap,
                    write.receiver,
                    write.key,
                    Descriptor::data(write.value).into(),
                    Self(Next::Write)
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
    fn set<H>(self, heap: &Heap<H>) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        jillclimb_proxy_trap::reflect(
            heap,
            ReflectMethod::Set,
            Arguments::Three([Value::Object(self.receiver), self.key.value(), self.value]),
            Resume(Next::Write),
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
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let definition = setter.builtin().definition();
    let receiver = if let Value::Object(id) = call.receiver
        && id != heap.intrinsic(definition.owner)?
    {
        id
    } else {
        let reason = match call.receiver {
            Value::Undefined => "undefined is not an object",
            Value::Null => "null is not an object",
            Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => "This setter requires an object receiver",
            Value::Object(_) => match setter {
                Setter::IteratorConstructor => {
                    "Cannot write to non-writable property '[object IteratorPrototype]'.constructor"
                }
                Setter::IteratorTag => {
                    "Cannot write to non-writable property '[object IteratorPrototype]'[Symbol.toStringTag]"
                }
                Setter::ErrorStack => {
                    "Cannot replace the stack property of Error.prototype through its setter"
                }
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
        value: call.arg(0),
    };
    if jillclimb_descriptor_value::requires_dispatch(heap.kind(receiver)?) {
        return jillclimb_proxy_trap::reflect(
            heap,
            ReflectMethod::GetOwnPropertyDescriptor,
            Arguments::Two([call.receiver, key.value()]),
            Resume(Next::Own(write)),
        );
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
    Ok(match result {
        Definition::Applied => DONE,
        Definition::Rejected => TYPE,
        Definition::Error(kind) => Complete(Error(kind)),
    })
}
