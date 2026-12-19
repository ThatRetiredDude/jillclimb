//! Source text exposed by `Function.prototype.toString`.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{FunctionId, FunctionKind, SourceSpan};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Render, Strings};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Source<'a> {
    parts: [SourceSpan<'a>; 3],
}

// Both passes read the same immutable bytecode or builtin name. A decoded
// surrogate marker takes one UTF-16 unit, not the two its scalar suggests.
impl<H: Host> Render<H> for &Source<'_> {
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        _: Strings<'_>,
        mut output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let mut written = 0usize;
        for mut part in self.parts {
            while part.byte_len() != 0 {
                let (chunk, rest) = part.split_chunk().ok_or(Fault::InvalidState)?;
                budget.charge_fuel(host, chunk.byte_len()).await?;
                for unit in chunk.units().ok_or(Fault::InvalidState)? {
                    if let Some(dest) = output.as_deref_mut() {
                        *dest.get_mut(written).ok_or(Fault::Capacity)? = unit;
                    }
                    written = written.checked_add(1).ok_or(Fault::Overflow)?;
                }
                part = rest;
            }
        }
        Ok(written)
    }
}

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
    heap.check_payer(budget)?;
    let kind = if let Value::Object(object) = receiver {
        Some(heap.kind(object)?)
    } else {
        None
    };
    let code;
    let source = if let Some(ObjectKind::Function {
        program, function, ..
    }) = kind
    {
        // Code indices cannot identify the registry. Keep the linked image
        // through both render passes, including any fuel suspension.
        code = programs.invocation(budget, heap, CodeId(program))?;
        let meta = code
            .function(FunctionId(function))
            .ok_or(Fault::InvalidState)?;
        let start = usize::try_from(meta.source_start).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(meta.source_end).map_err(|_| Fault::Overflow)?;
        let span = code.source_span(start..end).ok_or(Fault::InvalidState)?;
        // Generated class accessors have no method source. Use the
        // NativeFunction form without reading a mutable guest property.
        if meta.kind == FunctionKind::Method && span.byte_len() == 0 {
            None
        } else {
            Some(span)
        }
    } else {
        None
    };
    budget.charge_fuel(host, 1).await?;
    let Some(kind) = kind else {
        return Ok(TYPE_ERROR);
    };
    let parts = if let Some(span) = source {
        ["".into(), span, "".into()]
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
        [
            "function ".into(),
            name.into(),
            "() { [native code] }".into(),
        ]
    } else {
        return Ok(TYPE_ERROR);
    };
    let source = Source { parts };
    let len = pin!(source.render(host, budget, heap.strings()?, None)).await?;
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let text = pin!(heap.create_string_async(host, budget, len, &source)).await?;
    Ok(BuiltinStep::Return(Value::String(text)))
}
