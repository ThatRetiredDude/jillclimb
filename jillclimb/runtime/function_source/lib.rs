//! Source text exposed by `Function.prototype.toString`.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{FunctionId, FunctionKind, SourceEncoding};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Guest functions preserve spelling, whitespace and comments. Native
/// functions use their immutable initial name regardless of property edits.
pub async fn to_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &Programs<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(object) = receiver else {
        return Ok(TYPE_ERROR);
    };
    let kind = heap.kind(object)?;
    let code;
    let mut encoding = SourceEncoding::Utf8;
    let source = if let ObjectKind::Function {
        program, function, ..
    } = kind
    {
        code = programs.borrowed(CodeId(program))?;
        let meta = code
            .function(FunctionId(function))
            .ok_or(Fault::InvalidState)?;
        let start = usize::try_from(meta.source_start).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(meta.source_end).map_err(|_| Fault::Overflow)?;
        let bytes = code
            .encoded_source_bytes()
            .and_then(|s| s.get(start..end))
            .ok_or(Fault::InvalidState)?;
        // Generated class accessors have no method source. Use the
        // NativeFunction form without reading a mutable guest property.
        if meta.kind == FunctionKind::Method && bytes.is_empty() {
            None
        } else {
            encoding = code.source_encoding();
            Some(bytes)
        }
    } else {
        None
    };
    let parts: [&[u8]; 3] = if let Some(bytes) = source {
        [b"", bytes, b""]
    } else if kind.is_callable() {
        let name = if let ObjectKind::Builtin(builtin) = kind {
            // The legacy RegExp keys with punctuation need computed
            // PropertyNames in NativeFunction syntax. Keep their public
            // accessor names and their identities unchanged.
            match builtin.definition().name {
                "get $&" => r#"get ["$&"]"#,
                "get $+" => r#"get ["$+"]"#,
                "get $`" => r#"get ["$`"]"#,
                "get $'" => r#"get ["$'"]"#,
                name => name,
            }
        } else {
            ""
        };
        [b"function ", name.as_bytes(), b"() { [native code] }"]
    } else {
        return Ok(TYPE_ERROR);
    };
    // UTF-8 byte length is an upper bound on UTF-16 units.
    let mut capacity = 0usize;
    for part in parts {
        capacity = capacity.checked_add(part.len()).ok_or(Fault::Overflow)?;
    }
    pin!(heap.reserve(host, budget, 1, capacity)).await?;
    let text = heap.create_string(host, budget, capacity, |_, dest, budget| {
        let mut output = dest.iter_mut();
        for mut bytes in parts {
            while !bytes.is_empty() {
                // Split on scalar boundaries to poll cancellation during
                // both UTF-8 validation and conversion of long source spans.
                let mut end = bytes.len().min(1024);
                while matches!(bytes.get(end), Some(0x80..=0xbf)) {
                    end = end.checked_sub(1).ok_or(Fault::InvalidState)?;
                }
                if end == 0 {
                    return Err(Fault::InvalidState);
                }
                budget.charge(host, Resource::Fuel, end)?;
                let (prefix, rest) = bytes.split_at_checked(end).ok_or(Fault::InvalidState)?;
                let chunk = str::from_utf8(prefix).map_err(|_| Fault::InvalidState)?;
                for unit in encoding.text(chunk).units() {
                    *output.next().ok_or(Fault::Capacity)? = unit;
                }
                bytes = rest;
            }
        }
        capacity.checked_sub(output.len()).ok_or(Fault::Capacity)
    })?;
    Ok(BuiltinStep::Return(Value::String(text)))
}
