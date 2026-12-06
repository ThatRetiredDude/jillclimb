//! Dispatch through the native identity stored in a realm's function object.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, ErrorKind};
use heap::Heap;
use intrinsic::{
    Builtin, FunctionMethod, IteratorMethod, Key, Role, StringMethod, WellKnownSymbol,
};
use policy::{Budget, Fault, Resource};
use value::Value;

pub use json_builtin::{JsonHost, JsonRecord};

/// Storage services used by built-ins, always supplied by the executing realm.
pub trait BuiltinHost: JsonHost {}

impl<H> BuiltinHost for H where H: JsonHost {}

/// Run one native operation. The VM checks constructor eligibility of the
/// new target and validates references to its separate integer store.
pub async fn dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BuiltinHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    // Check all incoming handles before any heap growth can make a stale
    // out-of-range ID appear valid.
    heap.check_value(call.receiver)?;
    if let Some(target) = call.new_target {
        heap.kind(target)?;
    }
    for &arg in call.args {
        budget.charge(host, Resource::Fuel, 1)?;
        heap.check_value(arg)?;
    }
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    if builtin == Builtin::Function(FunctionMethod::Prototype) {
        return Ok(BuiltinStep::Return(Value::Undefined));
    }
    if builtin == Builtin::Function(FunctionMethod::ThrowTypeError) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let def = builtin.definition();
    if builtin == Builtin::Iterator(IteratorMethod::Iterator)
        || (def.role == Role::Getter && def.key == Key::Symbol(WellKnownSymbol::Species))
    {
        return Ok(BuiltinStep::Return(call.receiver));
    }
    // Pin mutually exclusive handler futures in place. In unoptimized builds
    // IntoFuture temporaries would otherwise reserve stack space for every arm.
    if let Builtin::Intl(method) = builtin {
        return pin!(intl_builtin::call(host, budget, heap, method, call)).await;
    }
    if builtin == Builtin::String(StringMethod::Normalize) {
        return pin!(intl_builtin::normalize(host, budget, heap, call)).await;
    }
    if let Builtin::String(method) = builtin {
        return pin!(string_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Uri(method) = builtin {
        return pin!(uri_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Object(method) = builtin {
        return pin!(object_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::RegExp(method) = builtin {
        return pin!(regexp_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Json(method) = builtin {
        return pin!(json_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Boolean(method) = builtin {
        return pin!(boolean_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Symbol(method) = builtin {
        return pin!(symbol_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Number(method) = builtin {
        return pin!(number_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Math(method) = builtin {
        return pin!(math_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Date(method) = builtin {
        return pin!(date_builtin::call(host, budget, heap, method, call)).await;
    }
    // TODO(anp) route additional families as their call handlers become available.
    Err(Fault::Unsupported)
}
