//! ECMAScript regular expression accessors and string output.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, Intrinsic, Key, RegExpMethod};
use policy::{Budget, Fault, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

// ECMA-262 Get order is observable, including on generic objects.
const FLAGS: [(RegExpMethod, u8); 8] = [
    (RegExpMethod::HasIndices, b'd'),
    (RegExpMethod::Global, b'g'),
    (RegExpMethod::IgnoreCase, b'i'),
    (RegExpMethod::Multiline, b'm'),
    (RegExpMethod::DotAll, b's'),
    (RegExpMethod::Unicode, b'u'),
    (RegExpMethod::UnicodeSets, b'v'),
    (RegExpMethod::Sticky, b'y'),
];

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

enum Member {
    Value(Value),
    Getter(RegExpMethod),
}

impl Member {
    fn lookup<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: ObjectId,
        key: &[u16],
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(key) = heap.find(host, budget, key)? else {
            return Ok(Self::Value(Value::Undefined));
        };
        let descriptor = heap.lookup(host, budget, id, PropertyKey::String(key))?;
        if let Some(Descriptor {
            kind: Kind::Accessor { get: Some(get), .. },
            ..
        }) = descriptor
            && let ObjectKind::Builtin(Builtin::RegExp(method)) = heap.kind(get)?
        {
            return Ok(Self::Getter(method));
        }
        Ok(Self::Value(data(descriptor)?))
    }
}

pub async fn escape<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    input: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::String(string) = input else {
        return Ok(TYPE_ERROR);
    };
    Text::Escape.create(host, budget, heap, Some(string)).await
}

pub async fn source<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(object) = receiver else {
        return Ok(TYPE_ERROR);
    };
    let input = if let ObjectKind::RegExp { source, .. } = heap.kind(object)? {
        Some(source)
    } else if object == heap.intrinsic(Intrinsic::RegExpPrototype)? {
        None
    } else {
        return Ok(TYPE_ERROR);
    };
    Text::Source.create(host, budget, heap, input).await
}

pub fn has_flag<H>(
    heap: &Heap<H>,
    receiver: Value,
    method: RegExpMethod,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let (_, flag) = FLAGS
        .into_iter()
        .find(|(getter, _)| *getter == method)
        .ok_or(Fault::Unsupported)?;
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

pub fn read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
    key: &[u16],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(key) = heap.find(host, budget, key)? else {
        return Ok(Value::Undefined);
    };
    data(heap.lookup(host, budget, id, PropertyKey::String(key))?)
}

pub fn data<E>(descriptor: Option<Descriptor>) -> Result<Value, Fault<E>> {
    match descriptor.map(|property| property.kind) {
        Some(Kind::Data { value, .. }) => Ok(value),
        // TODO(anp) Resume from accessors once the VM can make nested guest calls.
        Some(Kind::Accessor { get: Some(_), .. }) => Err(Fault::Unsupported),
        Some(Kind::Accessor { get: None, .. }) | None => Ok(Value::Undefined),
    }
}

/// Get the possibly overridden "flags" property, without applying `ToString`.
pub async fn get_flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    match Member::lookup(host, budget, heap, id, &b"flags".map(u16::from))? {
        Member::Value(value) => Ok(BuiltinStep::Return(value)),
        Member::Getter(RegExpMethod::Flags) => flags(host, budget, heap, Value::Object(id)).await,
        Member::Getter(method) => has_flag(heap, Value::Object(id), method),
    }
}

/// The flags getter is generic. Even genuine instances can override the
/// boolean properties or inherit getters assigned to different names.
pub async fn flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(id) = receiver else {
        return Ok(TYPE_ERROR);
    };
    let mut output = [0; FLAGS.len()];
    let mut count = 0usize;
    for (method, letter) in FLAGS {
        let Key::String(name) = Builtin::RegExp(method).definition().key else {
            return Err(Fault::InvalidState);
        };
        let mut storage = [0; "unicodeSets".len()];
        let key = storage.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
        for (unit, byte) in key.iter_mut().zip(name.bytes()) {
            *unit = u16::from(byte);
        }
        let value = match Member::lookup(host, budget, heap, id, key)? {
            Member::Value(value) => value,
            Member::Getter(getter) => {
                let step = has_flag(heap, receiver, getter)?;
                let BuiltinStep::Return(value) = step else {
                    return Ok(step);
                };
                value
            }
        };
        if coerce::to_boolean(heap, value)? {
            *output.get_mut(count).ok_or(Fault::InvalidState)? = letter;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
        }
    }
    let flags = output.get(..count).ok_or(Fault::InvalidState)?;
    let id = coerce::ascii_string(host, budget, heap, flags).await?;
    Ok(BuiltinStep::Return(Value::String(id)))
}

/// Read and coerce "source" before accessing "flags".
pub async fn to_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(id) = receiver else {
        return Ok(TYPE_ERROR);
    };
    let first = match Member::lookup(host, budget, heap, id, &b"source".map(u16::from))? {
        Member::Value(value) => BuiltinStep::Return(value),
        Member::Getter(RegExpMethod::Source) => source(host, budget, heap, receiver).await?,
        Member::Getter(method) => has_flag(heap, receiver, method)?,
    };
    let BuiltinStep::Return(value) = first else {
        return Ok(first);
    };
    let Some(pattern) = coerce::Text::new(value)? else {
        return Ok(TYPE_ERROR);
    };
    let step = get_flags(host, budget, heap, id).await?;
    let BuiltinStep::Return(value) = step else {
        return Ok(step);
    };
    let Some(flags) = coerce::Text::new(value)? else {
        return Ok(TYPE_ERROR);
    };
    let len = pattern
        .units(heap.strings()?)?
        .len()
        .checked_add(flags.units(heap.strings()?)?.len())
        .and_then(|len| len.checked_add(2))
        .ok_or(Fault::Overflow)?;
    heap.reserve(host, budget, 1, len).await?;
    let text = heap.create_string(host, budget, len, |strings, output, budget| {
        let mut to = output.iter_mut();
        for part in [
            &[0x2f],
            pattern.units(strings)?,
            &[0x2f],
            flags.units(strings)?,
        ] {
            for &unit in part {
                budget.charge(host, Resource::Fuel, 1)?;
                *to.next().ok_or(Fault::Capacity)? = unit;
            }
        }
        if to.next().is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(len)
    })?;
    Ok(BuiltinStep::Return(Value::String(text)))
}
