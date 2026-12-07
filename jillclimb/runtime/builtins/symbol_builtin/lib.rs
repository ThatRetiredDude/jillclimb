//! ECMA-262 Symbol constructor, registry and prototype methods.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::SymbolMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{StringId, SymbolId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    registered: bool,
    next: jillclimb_text_primitive::Resume,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: SymbolMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    // Even the Symbol constructor rejects construction before coercion.
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    match method {
        SymbolMethod::Constructor | SymbolMethod::For => {
            let argument = call.arg(0);
            if method == SymbolMethod::Constructor && matches!(argument, Value::Undefined) {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let id = heap.create_symbol(host, budget, None)?;
                return Ok(Complete(Return(Value::Symbol(id))));
            }
            let step = pin!(jillclimb_text_primitive::begin(
                host, budget, heap, argument
            ))
            .await?;
            pin!(create(
                host,
                budget,
                heap,
                method == SymbolMethod::For,
                step
            ))
            .await
        }
        SymbolMethod::KeyFor => {
            let Value::Symbol(symbol) = call.arg(0) else {
                return Ok(TYPE_ERROR);
            };
            let key = heap.symbol_key(symbol)?;
            Ok(Complete(Return(
                key.map_or(Value::Undefined, Value::String),
            )))
        }
        SymbolMethod::Description
        | SymbolMethod::ValueOf
        | SymbolMethod::ToPrimitive
        | SymbolMethod::ToString => {
            let symbol = if let Value::Symbol(symbol) = call.receiver {
                symbol
            } else if let Value::Object(id) = call.receiver
                && let ObjectKind::Symbol(symbol) = heap.kind(id)?
            {
                symbol
            } else {
                return Ok(TYPE_ERROR);
            };
            let description = heap.symbol(symbol)?;
            let value = if method == SymbolMethod::Description {
                description.map_or(Value::Undefined, Value::String)
            } else if method == SymbolMethod::ToString {
                Value::String(pin!(descriptive_string(host, budget, heap, symbol)).await?)
            } else {
                Value::Symbol(symbol)
            };
            Ok(Complete(Return(value)))
        }
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_text_primitive::resume(
        host,
        budget,
        heap,
        resume.next,
        result
    ))
    .await?;
    pin!(create(host, budget, heap, resume.registered, step)).await
}

/// Undefined *after* object coercion denotes the string "undefined".
/// Registry lookup observes any symbols registered by the conversion.
async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registered: bool,
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Complete(Return(argument)) = step else {
        return Ok(step.map_resume(|next| Resume { registered, next }));
    };
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(text) = Text::new(argument)? else {
        return Ok(TYPE_ERROR);
    };
    let units = text.units(heap.strings()?)?;
    let stored = if let Value::String(id) = argument {
        Some(id)
    } else {
        heap.find(host, budget, units)?
    };
    if registered
        && let Some(id) = stored
        && let Some(symbol) = heap.find_registered_symbol(host, budget, id)?
    {
        return Ok(Complete(Return(Value::Symbol(symbol))));
    }
    // Stage any newly interned description together with its symbol.
    let (slots, capacity) = if stored.is_some() {
        (1, 0)
    } else {
        (2, units.len())
    };
    pin!(heap.reserve(host, budget, slots, capacity)).await?;
    let mut batch = heap.batch();
    let description = match stored {
        Some(id) => id,
        None => text.intern(host, budget, &mut batch)?,
    };
    let symbol = if registered {
        batch.registered_symbol(host, budget, description)?
    } else {
        batch.create_symbol(host, budget, Some(description))?
    };
    budget.check(host)?;
    batch.commit();
    Ok(Complete(Return(Value::Symbol(symbol))))
}

/// Used by both `Symbol.prototype.toString` and `String(symbol)`.
pub async fn descriptive_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    symbol: SymbolId,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let description = heap.symbol(symbol)?;
    let len = match description {
        Some(id) => heap.string(id)?.len(),
        None => 0,
    };
    let capacity = len.checked_add("Symbol()".len()).ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, capacity)).await?;
    heap.create_string(host, budget, capacity, |strings, output, budget| {
        let text = match description {
            Some(id) => strings.get(id).ok_or(Fault::InvalidState)?,
            None => &[],
        };
        if text.len() != len {
            return Err(Fault::InvalidState);
        }
        let units = "Symbol("
            .encode_utf16()
            .chain(text.iter().copied())
            .chain([u16::from(b')')]);
        let mut output = output.iter_mut();
        for unit in units {
            budget.charge(host, Resource::Fuel, 1)?;
            *output.next().ok_or(Fault::Capacity)? = unit;
        }
        Ok(capacity)
    })
}
