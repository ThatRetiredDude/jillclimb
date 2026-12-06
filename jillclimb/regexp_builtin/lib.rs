//! Native `RegExp` operations on realm-owned objects and strings.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, RegExpMethod};
use policy::{Budget, Fault, Resource};
use value::{StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy)]
enum Text {
    Escape,
    Source,
}

impl Text {
    /// Size before requesting storage. Reborrow the input after suspension.
    async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        input: Option<StringId>,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let units = if let Some(id) = input {
            heap.string(id)?
        } else {
            &[]
        };
        let len = self.generate(host, budget, units, None)?;
        heap.reserve(host, budget, 1, len).await?;
        let id = heap.create_string(host, budget, len, |strings, output, budget| {
            let units = if let Some(id) = input {
                strings.get(id).ok_or(Fault::InvalidState)?
            } else {
                &[]
            };
            let written = self.generate(host, budget, units, Some(output))?;
            if written != len {
                return Err(Fault::InvalidState);
            }
            Ok(len)
        })?;
        Ok(BuiltinStep::Return(Value::String(id)))
    }

    fn generate<H>(
        self,
        host: &H,
        budget: &mut Budget,
        input: &[u16],
        mut output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut len = 0usize;
        let mut emit = |units: &[u16]| {
            budget.charge(host, Resource::Fuel, units.len())?;
            let end = len.checked_add(units.len()).ok_or(Fault::Overflow)?;
            if let Some(out) = &mut output {
                out.get_mut(len..end)
                    .ok_or(Fault::Capacity)?
                    .copy_from_slice(units);
            }
            len = end;
            Ok(())
        };
        match self {
            Self::Escape => {
                for piece in regexp_escape::escape(input) {
                    emit(piece.as_ref())?;
                }
            }
            Self::Source => {
                for piece in regexp_escape::source(input) {
                    emit(piece.as_ref())?;
                }
            }
        }
        Ok(len)
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let flag = match method {
        RegExpMethod::Escape => {
            let Value::String(string) = call.arg(0) else {
                return Ok(TYPE_ERROR);
            };
            return Text::Escape.create(host, budget, heap, Some(string)).await;
        }
        RegExpMethod::Species => return Ok(BuiltinStep::Return(call.receiver)),
        RegExpMethod::Source => {
            let Value::Object(object) = call.receiver else {
                return Ok(TYPE_ERROR);
            };
            let source = if let ObjectKind::RegExp { source, .. } = heap.kind(object)? {
                Some(source)
            } else if object == heap.intrinsic(Intrinsic::RegExpPrototype)? {
                None
            } else {
                return Ok(TYPE_ERROR);
            };
            return Text::Source.create(host, budget, heap, source).await;
        }
        RegExpMethod::HasIndices => b'd',
        RegExpMethod::Global => b'g',
        RegExpMethod::IgnoreCase => b'i',
        RegExpMethod::Multiline => b'm',
        RegExpMethod::DotAll => b's',
        RegExpMethod::Unicode => b'u',
        RegExpMethod::UnicodeSets => b'v',
        RegExpMethod::Sticky => b'y',
        // TODO(anp) Wire in the metered matcher and resumable guest calls.
        RegExpMethod::Constructor
        | RegExpMethod::Flags
        | RegExpMethod::Exec
        | RegExpMethod::Test
        | RegExpMethod::ToString
        | RegExpMethod::Compile
        | RegExpMethod::Match
        | RegExpMethod::MatchAll
        | RegExpMethod::Replace
        | RegExpMethod::Search
        | RegExpMethod::Split
        | RegExpMethod::Next => return Err(Fault::Unsupported),
    };
    has_flag(heap, call.receiver, flag)
}

fn has_flag<H>(heap: &Heap<H>, receiver: Value, flag: u8) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(object) = receiver else {
        return Ok(TYPE_ERROR);
    };
    if let ObjectKind::RegExp { flags, .. } = heap.kind(object)? {
        let units = heap.string(flags)?;
        if units.len() > 8 {
            return Err(Fault::InvalidState);
        }
        return Ok(BuiltinStep::Return(Value::Boolean(
            units.contains(&u16::from(flag)),
        )));
    }
    if object == heap.intrinsic(Intrinsic::RegExpPrototype)? {
        return Ok(BuiltinStep::Return(Value::Undefined));
    }
    Ok(TYPE_ERROR)
}
