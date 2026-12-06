//! ECMAScript regular expression accessors and string output.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, Intrinsic, Key, RegExpMethod};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::{Descriptor, Kind};
use value::{ObjectId, StringId, Value};

pub use access::{Get, named as lookup};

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

/// An inert flags spelling. Intrinsic flags stay in eight inline units;
/// an overridden string refers to the original, immutable guest value.
pub struct FlagText(Spelling);

impl FlagText {
    pub fn units<'a, H>(&'a self, heap: &'a Heap<H>) -> Result<&'a [u16], Fault<H::Error>>
    where
        H: HeapHost,
    {
        match &self.0 {
            Spelling::Intrinsic { units, len } => {
                units.get(..usize::from(*len)).ok_or(Fault::InvalidState)
            }
            Spelling::Primitive(value) => value.units(heap.strings()?),
        }
    }
}

enum Spelling {
    Intrinsic { units: [u16; FLAGS.len()], len: u8 },
    Primitive(coerce::Text),
}

/// One suspended getter or conversion. The caller saves it on the metered
/// guest frame stack. No descriptor or heap borrow survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    next: Next,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Return,
    Source(ObjectId),
    Suffix(Value),
}

#[derive(Clone, Copy, Debug)]
enum After {
    Get,
    Flag(Flags),
    Primitive(primitive::Resume),
}

enum Input {
    Read(ObjectId, Get),
    Flags(Flags),
    Value(Value),
}

/// Get each boolean property exactly once, in order. Its getter can change
/// the descriptor or value of any later property.
#[derive(Clone, Copy, Debug)]
struct Flags {
    id: ObjectId,
    property: u8,
    letters: [u8; FLAGS.len()],
    count: u8,
}

impl Flags {
    const fn new(id: ObjectId) -> Self {
        Self {
            id,
            property: 0,
            letters: [0; FLAGS.len()],
            count: 0,
        }
    }

    fn push<H>(&mut self, heap: &Heap<H>, value: Value) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (_, letter) = FLAGS
            .get(usize::from(self.property))
            .ok_or(Fault::InvalidState)?;
        if coerce::to_boolean(heap, value)? {
            *self
                .letters
                .get_mut(usize::from(self.count))
                .ok_or(Fault::InvalidState)? = *letter;
            self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        }
        self.property = self.property.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn collect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Collected, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let receiver = Value::Object(self.id);
        while let Some(&(method, _)) = FLAGS.get(usize::from(self.property)) {
            let Key::String(name) = Builtin::RegExp(method).definition().key else {
                return Err(Fault::InvalidState);
            };
            let mut storage = [0; "unicodeSets".len()];
            let key = storage.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
            for (unit, byte) in key.iter_mut().zip(name.bytes()) {
                *unit = u16::from(byte);
            }
            let value = match lookup(host, budget, heap, self.id, key)? {
                Get::Value(value) => value,
                Get::Getter(callee) => {
                    if let ObjectKind::Builtin(Builtin::RegExp(getter)) = heap.kind(callee)?
                        && flag(getter).is_some()
                    {
                        let result = has_flag(heap, receiver, getter)?;
                        let BuiltinStep::Return(value) = result else {
                            return Ok(Collected::Incompatible);
                        };
                        value
                    } else {
                        // A getter may even be the flags getter itself. Only
                        // the guest frame stack can invoke it recursively.
                        return Ok(Collected::Getter(callee, self));
                    }
                }
            };
            self.push(heap, value)?;
        }
        Ok(Collected::Ready(self))
    }
}

enum Collected {
    Ready(Flags),
    Getter(ObjectId, Flags),
    Incompatible,
}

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

fn flag(method: RegExpMethod) -> Option<u8> {
    let (_, flag) = FLAGS.into_iter().find(|(getter, _)| *getter == method)?;
    Some(flag)
}

pub fn has_flag<H>(
    heap: &Heap<H>,
    receiver: Value,
    method: RegExpMethod,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let flag = flag(method).ok_or(Fault::InvalidState)?;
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
    match lookup(host, budget, heap, id, key)? {
        Get::Value(value) => Ok(value),
        Get::Getter(_) => Err(Fault::Unsupported),
    }
}

pub fn data<E>(descriptor: Option<Descriptor>) -> Result<Value, Fault<E>> {
    match descriptor.map(|property| property.kind) {
        Some(Kind::Data { value, .. }) => Ok(value),
        // TODO(anp) Resume from accessors once the VM can make nested guest calls.
        Some(Kind::Accessor { get: Some(_), .. }) => Err(Fault::Unsupported),
        Some(Kind::Accessor { get: None, .. }) | None => Ok(Value::Undefined),
    }
}

/// Read and convert observable flags for a native symbol method. A caller
/// that needs a JS-visible value or a guest getter uses `begin_flags`.
/// `None` requests a guest `TypeError`.
pub fn native_flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<Option<FlagText>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let raw = match lookup(host, budget, heap, id, &b"flags".map(u16::from))? {
        Get::Value(value) => value,
        Get::Getter(callee) => {
            let ObjectKind::Builtin(Builtin::RegExp(method)) = heap.kind(callee)? else {
                return Err(Fault::Unsupported);
            };
            if method == RegExpMethod::Flags {
                let read = Flags::new(id).collect(host, budget, heap)?;
                budget.check(host)?;
                return match read {
                    Collected::Ready(flags) => Ok(Some(FlagText(Spelling::Intrinsic {
                        units: flags.letters.map(u16::from),
                        len: flags.count,
                    }))),
                    Collected::Getter(..) => Err(Fault::Unsupported),
                    Collected::Incompatible => Ok(None),
                };
            }
            if flag(method).is_none() {
                return Err(Fault::Unsupported);
            }
            let step = has_flag(heap, Value::Object(id), method)?;
            budget.check(host)?;
            let BuiltinStep::Return(value) = step else {
                return Ok(None);
            };
            value
        }
    };
    budget.check(host)?;
    Ok(coerce::Text::new(raw)?.map(|text| FlagText(Spelling::Primitive(text))))
}

/// Get the possibly overridden flags value without applying `ToString`.
pub async fn begin_flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let flags = lookup(host, budget, heap, id, &b"flags".map(u16::from))?;
    pin!(drive(
        host,
        budget,
        heap,
        Next::Return,
        Input::Read(id, flags)
    ))
    .await
}

/// Start the flags getter or `RegExp.prototype.toString`.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(id) = receiver else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    let (next, input) = if method == RegExpMethod::Flags {
        (Next::Return, Input::Flags(Flags::new(id)))
    } else if method == RegExpMethod::ToString {
        let source = lookup(host, budget, heap, id, &b"source".map(u16::from))?;
        (Next::Source(id), Input::Read(id, source))
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(drive(host, budget, heap, next, input)).await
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
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    heap.check_value(value)?;
    let next = resume.next;
    let input = match resume.after {
        After::Get => Input::Value(value),
        After::Flag(mut flags) => {
            flags.push(heap, value)?;
            Input::Flags(flags)
        }
        After::Primitive(state) => {
            let step = pin!(primitive::resume(host, budget, heap, state, Ok(value))).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|state| Resume {
                    next,
                    after: After::Primitive(state),
                }));
            };
            Input::Value(value)
        }
    };
    pin!(drive(host, budget, heap, next, input)).await
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut next: Next,
    mut input: Input,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        let raw = match input {
            Input::Value(value) | Input::Read(_, Get::Value(value)) => value,
            Input::Read(id, Get::Getter(callee)) => {
                let receiver = Value::Object(id);
                let kind = heap.kind(callee)?;
                if matches!(
                    kind,
                    ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Flags))
                ) {
                    input = Input::Flags(Flags::new(id));
                    continue;
                }
                // An aliased source getter can allocate arbitrary-length text.
                // Native flags collection reserves room for just eight letters.
                let step = if matches!(next, Next::Source(_))
                    && matches!(
                        kind,
                        ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Source))
                    ) {
                    pin!(source(host, budget, heap, receiver)).await?
                } else if let ObjectKind::Builtin(Builtin::RegExp(method)) = kind
                    && flag(method).is_some()
                {
                    has_flag(heap, receiver, method)?
                } else {
                    return Ok(CallStep::Call {
                        callee,
                        receiver,
                        args: Arguments::None,
                        resume: Resume {
                            next,
                            after: After::Get,
                        },
                    });
                };
                let BuiltinStep::Return(value) = step else {
                    return Ok(CallStep::Complete(step));
                };
                value
            }
            Input::Flags(flags) => match flags.collect(host, budget, heap)? {
                Collected::Ready(flags) => {
                    let text = flags
                        .letters
                        .get(..usize::from(flags.count))
                        .ok_or(Fault::InvalidState)?;
                    let id = pin!(coerce::ascii_string(host, budget, heap, text)).await?;
                    Value::String(id)
                }
                Collected::Getter(callee, flags) => {
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(flags.id),
                        args: Arguments::None,
                        resume: Resume {
                            next,
                            after: After::Flag(flags),
                        },
                    });
                }
                Collected::Incompatible => return Ok(CallStep::Complete(TYPE_ERROR)),
            },
        };
        if matches!(next, Next::Return) {
            return Ok(CallStep::Complete(BuiltinStep::Return(raw)));
        }
        let value = if let Value::Object(_) = raw {
            let step = pin!(primitive::begin(host, budget, heap, raw, Hint::String)).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|state| Resume {
                    next,
                    after: After::Primitive(state),
                }));
            };
            value
        } else {
            raw
        };
        match next {
            Next::Source(id) => {
                // A symbol must throw before "flags" is even looked up.
                if coerce::Text::new(value)?.is_none() {
                    return Ok(CallStep::Complete(TYPE_ERROR));
                }
                next = Next::Suffix(value);
                input = Input::Read(
                    id,
                    lookup(host, budget, heap, id, &b"flags".map(u16::from))?,
                );
            }
            Next::Suffix(pattern) => {
                return Ok(CallStep::Complete(
                    pin!(join(host, budget, heap, pattern, value)).await?,
                ));
            }
            Next::Return => return Err(Fault::InvalidState),
        }
    }
}

/// Direct callers cannot invoke guest callbacks.
pub const fn immediate<R, E>(step: CallStep<R>) -> Result<BuiltinStep, Fault<E>>
where
    R: Copy,
{
    match step {
        CallStep::Complete(outcome) => Ok(outcome),
        CallStep::Call { .. } | CallStep::Forward { .. } => Err(Fault::Unsupported),
    }
}

pub async fn get_flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    immediate(pin!(begin_flags(host, budget, heap, id)).await?)
}

pub async fn flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    immediate(pin!(begin(host, budget, heap, RegExpMethod::Flags, receiver)).await?)
}

pub async fn to_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    immediate(pin!(begin(host, budget, heap, RegExpMethod::ToString, receiver)).await?)
}

async fn join<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pattern: Value,
    flags: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(pattern) = coerce::Text::new(pattern)? else {
        return Ok(TYPE_ERROR);
    };
    let Some(flags) = coerce::Text::new(flags)? else {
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
