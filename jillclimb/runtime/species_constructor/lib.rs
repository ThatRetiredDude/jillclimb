//! ECMA-262 `SpeciesConstructor` for operations that immediately construct
//! their result. Only the fallback and the next property survive guest code.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxyKind};
use jillclimb_intrinsic::{
    ArrayBufferMethod, Builtin, Intrinsic, SharedArrayBufferMethod, TypedArrayMethod,
    WellKnownSymbol,
};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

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
            Err(error) => {
                heap.check_value(error)?;
                return Ok(CallStep::Complete(BuiltinStep::Throw(error)));
            }
        };
        heap.check_value(value)?;
        match self.0 {
            Phase::Constructor(default) => pin!(species(host, budget, heap, default, value)).await,
            Phase::Species(default) => resolve(heap, default, value),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Constructor(Intrinsic),
    Species(Intrinsic),
}

/// Select a constructor for a subsequent `[[Construct]]`. The VM checks
/// guest function metadata and bound targets when it receives that request.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: ObjectId,
    default: Intrinsic,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let name = b"constructor".map(u16::from);
    let step = pin!(jillclimb_proxy_trap::read_named(
        host, budget, heap, source, &name
    ))
    .await?;
    let CallStep::Complete(BuiltinStep::Return(constructor)) = step else {
        return Ok(step.map_resume(|()| Resume(Phase::Constructor(default))));
    };
    pin!(species(host, budget, heap, default, constructor)).await
}

async fn species<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    default: Intrinsic,
    constructor: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(constructor, Value::Undefined) {
        return resolve(heap, default, Value::Undefined);
    }
    if !matches!(constructor, Value::Object(_)) {
        return Ok(TYPE_ERROR);
    }
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species)?);
    let step = pin!(jillclimb_proxy_trap::read_key_v(
        host,
        budget,
        heap,
        constructor,
        key
    ))
    .await?;
    let value = match step {
        CallStep::Complete(BuiltinStep::Return(value)) => value,
        // These intrinsic getters always return their receiver. A proxy or
        // bound wrapper still goes through the ordinary guest frame stack.
        CallStep::Call {
            callee, receiver, ..
        } if matches!(
            heap.kind(callee)?,
            ObjectKind::Builtin(
                Builtin::ArrayBuffer(ArrayBufferMethod::Species)
                    | Builtin::SharedArrayBuffer(SharedArrayBufferMethod::Species)
                    | Builtin::TypedArray(TypedArrayMethod::Species)
            )
        ) =>
        {
            receiver
        }
        CallStep::Complete(_) | CallStep::Call { .. } | CallStep::Forward { .. } => {
            return Ok(step.map_resume(|()| Resume(Phase::Species(default))));
        }
    };
    resolve(heap, default, value)
}

fn resolve<H>(
    heap: &Heap<H>,
    default: Intrinsic,
    species: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let callee = match species {
        Value::Undefined | Value::Null => heap.intrinsic(default)?,
        Value::Object(id) => id,
        Value::Boolean(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Symbol(_)
        | Value::BigInt(_) => return Ok(TYPE_ERROR),
    };
    let kind = heap.kind(callee)?;
    if !matches!(kind, ObjectKind::Builtin(f) if f.is_constructor())
        && !matches!(
            kind,
            ObjectKind::Function { .. }
                | ObjectKind::BoundFunction { .. }
                | ObjectKind::Proxy {
                    kind: ProxyKind::Constructor,
                    ..
                }
        )
    {
        return Ok(TYPE_ERROR);
    }
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        callee,
    ))))
}
