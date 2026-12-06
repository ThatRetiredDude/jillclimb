//! Single-property Object methods, including legacy accessor methods.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Call, CallStep, ErrorKind};
use coerce::to_property_key;
use descriptor_value::Definition;
use heap::{Heap, HeapHost};
use intrinsic::ObjectMethod;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::{Change, Kind, Partial};
use to_object::to_object;
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Operation, primitive::Resume),
    Define(ObjectId, property_definition::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    HasOwn(ObjectId),
    Receiver {
        enumerable: bool,
    },
    Describe(ObjectId),
    Define(ObjectId),
    Install {
        object: ObjectId,
        function: ObjectId,
        getter: bool,
    },
    Lookup {
        object: ObjectId,
        getter: bool,
    },
}

impl Operation {
    async fn apply<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        step: CallStep<primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Complete(Return(primitive)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        let key = pin!(to_property_key(host, budget, heap, primitive)).await?;
        let value = match self {
            Self::HasOwn(id) => Value::Boolean(heap.own(host, budget, id, key)?.is_some()),
            Self::Receiver { enumerable } => {
                let Some(id) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
                    return Ok(TYPE_ERROR);
                };
                Value::Boolean(
                    heap.own(host, budget, id, key)?
                        .is_some_and(|d| !enumerable || d.enumerable),
                )
            }
            Self::Describe(id) => {
                pin!(descriptor_value::get_own(host, budget, heap, id, key)).await?
            }
            Self::Define(id) => {
                let step = pin!(property_definition::define(
                    host,
                    budget,
                    heap,
                    id,
                    key,
                    call.arg(2)
                ))
                .await?;
                return Ok(defined(id, step));
            }
            Self::Install {
                object,
                function,
                getter,
            } => {
                let change = if getter {
                    Change::Accessor {
                        get: Some(Some(function)),
                        set: None,
                    }
                } else {
                    Change::Accessor {
                        get: None,
                        set: Some(Some(function)),
                    }
                };
                let update = Partial {
                    change,
                    enumerable: Some(true),
                    configurable: Some(true),
                };
                match pin!(descriptor_value::apply(
                    host, budget, heap, object, key, update
                ))
                .await?
                {
                    Definition::Applied => Value::Undefined,
                    Definition::Rejected => return Ok(TYPE_ERROR),
                    Definition::Error(error) => return Ok(Complete(Error(error))),
                }
            }
            Self::Lookup { object, getter } => {
                if let Some(property) = heap.lookup(host, budget, object, key)?
                    && let Kind::Accessor { get, set } = property.kind
                {
                    let function = if getter { get } else { set };
                    function.map_or(Value::Undefined, Value::Object)
                } else {
                    Value::Undefined
                }
            }
        };
        Ok(Complete(Return(value)))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let (op, key) = if matches!(
        method,
        ObjectMethod::HasOwnProperty | ObjectMethod::PropertyIsEnumerable
    ) {
        // These prototype methods coerce the key before even rejecting
        // an undefined or null receiver.
        let enumerable = method == ObjectMethod::PropertyIsEnumerable;
        (Operation::Receiver { enumerable }, call.arg(0))
    } else if method == ObjectMethod::DefineProperty {
        let Value::Object(id) = call.arg(0) else {
            return Ok(TYPE_ERROR);
        };
        (Operation::Define(id), call.arg(1))
    } else if matches!(
        method,
        ObjectMethod::GetOwnPropertyDescriptor | ObjectMethod::HasOwn
    ) {
        let Some(id) = pin!(to_object(host, budget, heap, call.arg(0))).await? else {
            return Ok(TYPE_ERROR);
        };
        let op = if method == ObjectMethod::HasOwn {
            Operation::HasOwn(id)
        } else {
            Operation::Describe(id)
        };
        (op, call.arg(1))
    } else {
        let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
            return Ok(TYPE_ERROR);
        };
        let op = if matches!(
            method,
            ObjectMethod::DefineGetter | ObjectMethod::DefineSetter
        ) {
            let Value::Object(function) = call.arg(1) else {
                return Ok(TYPE_ERROR);
            };
            if !heap.kind(function)?.is_callable() {
                return Ok(TYPE_ERROR);
            }
            Operation::Install {
                object,
                function,
                getter: method == ObjectMethod::DefineGetter,
            }
        } else if matches!(
            method,
            ObjectMethod::LookupGetter | ObjectMethod::LookupSetter
        ) {
            Operation::Lookup {
                object,
                getter: method == ObjectMethod::LookupGetter,
            }
        } else {
            return Err(Fault::InvalidState);
        };
        (op, call.arg(0))
    };
    let step = pin!(primitive::begin(host, budget, heap, key, Hint::String)).await?;
    pin!(op.apply(host, budget, heap, call, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(value) => {
            heap.check_value(value)?;
            return Ok(Complete(Throw(value)));
        }
    };
    heap.check_value(value)?;
    match state.0 {
        Phase::Key(op, next) => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(op.apply(host, budget, heap, call, step)).await
        }
        Phase::Define(id, next) => {
            let step = pin!(property_definition::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(defined(id, step))
        }
    }
}

fn defined(id: ObjectId, step: CallStep<property_definition::Resume>) -> CallStep<Resume> {
    if let Complete(Return(Value::Boolean(applied))) = step {
        if applied {
            Complete(Return(Value::Object(id)))
        } else {
            TYPE_ERROR
        }
    } else {
        step.map_resume(|next| Resume(Phase::Define(id, next)))
    }
}
