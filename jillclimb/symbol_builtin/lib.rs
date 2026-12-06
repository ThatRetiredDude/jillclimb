//! ECMA-262 Symbol constructor, registry and prototype methods.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::SymbolMethod;
use policy::{Budget, Fault, Resource};
use value::{StringId, SymbolId, Value};

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: SymbolMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    // Even the Symbol constructor rejects construction before coercion.
    if call.new_target.is_some() {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    match method {
        SymbolMethod::Constructor | SymbolMethod::For => {
            let argument = call.arg(0);
            if method == SymbolMethod::Constructor && matches!(argument, Value::Undefined) {
                heap.reserve(host, budget, 1, 0).await?;
                let id = heap.create_symbol(host, budget, None)?;
                return Ok(BuiltinStep::Return(Value::Symbol(id)));
            }
            budget.charge(host, Resource::Fuel, 1)?;
            let Some(text) = Text::new(argument)? else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let units = text.units(heap.strings()?)?;
            let stored = if let Value::String(id) = argument {
                Some(id)
            } else {
                heap.find(host, budget, units)?
            };
            if method == SymbolMethod::For
                && let Some(id) = stored
                && let Some(symbol) = heap.find_registered_symbol(host, budget, id)?
            {
                return Ok(BuiltinStep::Return(Value::Symbol(symbol)));
            }
            // Stage any newly interned description together with its
            // symbol, after the only potentially suspending reservation.
            let (slots, capacity) = if stored.is_some() {
                (1, 0)
            } else {
                (2, units.len())
            };
            heap.reserve(host, budget, slots, capacity).await?;
            let mut batch = heap.batch();
            let description = match stored {
                Some(id) => id,
                None => text.intern(host, budget, &mut batch)?,
            };
            let symbol = if method == SymbolMethod::For {
                batch.registered_symbol(host, budget, description)?
            } else {
                batch.create_symbol(host, budget, Some(description))?
            };
            budget.check(host)?;
            batch.commit();
            Ok(BuiltinStep::Return(Value::Symbol(symbol)))
        }
        SymbolMethod::KeyFor => {
            let Value::Symbol(symbol) = call.arg(0) else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let key = heap.symbol_key(symbol)?;
            Ok(BuiltinStep::Return(
                key.map_or(Value::Undefined, Value::String),
            ))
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
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let description = heap.symbol(symbol)?;
            let value = if method == SymbolMethod::Description {
                description.map_or(Value::Undefined, Value::String)
            } else if method == SymbolMethod::ToString {
                Value::String(descriptive_string(host, budget, heap, symbol).await?)
            } else {
                Value::Symbol(symbol)
            };
            Ok(BuiltinStep::Return(value))
        }
    }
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
    heap.reserve(host, budget, 1, capacity).await?;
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
