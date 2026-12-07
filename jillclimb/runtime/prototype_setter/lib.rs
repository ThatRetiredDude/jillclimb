//! ECMA-262 `SetterThatIgnoresPrototypeProperties` on the guest frame stack.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_descriptor_value::Definition;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{Builtin, Key, ReflectMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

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
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE);
    };
    let definition = builtin.definition();
    if receiver == heap.intrinsic(definition.owner)? {
        return Ok(TYPE);
    }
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
