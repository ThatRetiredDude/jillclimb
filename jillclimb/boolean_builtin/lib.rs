//! ECMA-262 Boolean constructor and prototype methods.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{BooleanMethod, Intrinsic};
use policy::{Budget, Fault};
use to_object::get_prototype_from_constructor;
use value::Value;

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: BooleanMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    match method {
        BooleanMethod::Constructor => {
            let boolean = coerce::to_boolean(heap, call.arg(0))?;
            let Some(target) = call.new_target else {
                return Ok(BuiltinStep::Return(Value::Boolean(boolean)));
            };
            let prototype = get_prototype_from_constructor(
                host,
                budget,
                heap,
                target,
                Intrinsic::BooleanPrototype,
            )?;
            heap.reserve(host, budget, 1, 0).await?;
            let object =
                heap.create_object(host, budget, ObjectKind::Boolean(boolean), Some(prototype))?;
            Ok(BuiltinStep::Return(Value::Object(object)))
        }
        BooleanMethod::ValueOf | BooleanMethod::ToString => {
            if call.new_target.is_some() {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            }
            let boolean = if let Value::Boolean(boolean) = call.receiver {
                boolean
            } else if let Value::Object(id) = call.receiver
                && let ObjectKind::Boolean(boolean) = heap.kind(id)?
            {
                boolean
            } else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let value = Value::Boolean(boolean);
            if method == BooleanMethod::ValueOf {
                return Ok(BuiltinStep::Return(value));
            }
            let text = coerce::to_string(host, budget, heap, value)
                .await?
                .ok_or(Fault::InvalidState)?;
            Ok(BuiltinStep::Return(Value::String(text)))
        }
    }
}
