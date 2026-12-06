//! Resumable conversions and property access for regular expression methods.
//! Only the operation and the primitive continuation cross guest calls.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Set};
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, index_units};
use length::Length;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::Descriptor;
use value::{ObjectId, PropertyKey, StringId, Value};

const LAST_INDEX: &[u8; 9] = b"lastIndex";
const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// The successful result of each conversion is a primitive. Reads of
/// index and arbitrary captures preserve the original guest value.
#[derive(Clone, Copy, Debug)]
pub enum Op {
    String(Value),
    /// Resolve all guest string conversions while leaving inline
    /// spellings out of the heap until the caller publishes its result.
    Text(Value),
    Number(Value),
    Flags(ObjectId),
    /// Read observable flags without interning primitive spellings.
    FlagsText(ObjectId),
    LastIndex(ObjectId),
    LastLength(ObjectId),
    SetIndex(ObjectId, Value),
    /// Advance a dynamic lastIndex after a global zero-length match.
    Advance {
        receiver: ObjectId,
        input: StringId,
        unicode: bool,
    },
    Whole(ObjectId),
    WholeText(ObjectId),
    Index(ObjectId),
    Groups(ObjectId),
    GetLength(ObjectId),
    GetIndex(ObjectId, usize),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Get(Conversion),
    Flags(Conversion, regexp_get::Resume),
    Number(Conversion, primitive::Resume),
    Text(Conversion, text_primitive::Resume),
    Set,
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Raw,
    String,
    Text,
    Number,
    Length,
    Advance(ObjectId, StringId, bool),
}

impl Conversion {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = match self {
            Self::Raw => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
            Self::String | Self::Text => pin!(text_primitive::begin(host, budget, heap, value))
                .await?
                .map_resume(|after| Resume(After::Text(self, after))),
            Self::Number | Self::Length | Self::Advance(..) => {
                pin!(primitive::begin(host, budget, heap, value, Hint::Number))
                    .await?
                    .map_resume(|after| Resume(After::Number(self, after)))
            }
        };
        pin!(self.finish(host, budget, heap, step)).await
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: CallStep<Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step);
        };
        let result = match self {
            Self::Text => (!matches!(value, Value::Symbol(_))).then_some(value),
            Self::String => pin!(coerce::to_string(host, budget, heap, value))
                .await?
                .map(Value::String),
            Self::Number => coerce::to_number(host, budget, heap, value)?.map(Value::Number),
            Self::Length => coerce::to_number(host, budget, heap, value)?
                .map(|number| Value::Number(Length::from_number(number).number())),
            Self::Advance(receiver, input, unicode) => {
                let Some(n) = coerce::to_number(host, budget, heap, value)? else {
                    return Ok(CallStep::Complete(TYPE_ERROR));
                };
                let next = next_index(heap, input, unicode, n)?;
                return pin!(assign(host, budget, heap, receiver, next)).await;
            }
            Self::Raw => return Err(Fault::InvalidState),
        };
        budget.check(host)?;
        Ok(CallStep::Complete(
            result.map_or(TYPE_ERROR, BuiltinStep::Return),
        ))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    op: Op,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let last = LAST_INDEX.map(u16::from);
    let index = b"index".map(u16::from);
    let groups = b"groups".map(u16::from);
    let length = b"length".map(u16::from);
    let zero = [u16::from(b'0')];
    let mut digits = [0u16; 20];
    let (id, name, how) = match op {
        Op::String(value) => {
            return pin!(Conversion::String.begin(host, budget, heap, value)).await;
        }
        Op::Text(value) => {
            return pin!(Conversion::Text.begin(host, budget, heap, value)).await;
        }
        Op::Number(value) => {
            return pin!(Conversion::Number.begin(host, budget, heap, value)).await;
        }
        Op::Flags(id) | Op::FlagsText(id) => {
            let how = if matches!(op, Op::FlagsText(_)) {
                Conversion::Text
            } else {
                Conversion::String
            };
            let step = pin!(regexp_get::begin_flags(host, budget, heap, id)).await?;
            return pin!(flags(host, budget, heap, how, step)).await;
        }
        Op::SetIndex(id, value) => return pin!(assign(host, budget, heap, id, value)).await,
        Op::LastIndex(id) => (id, last.as_slice(), Conversion::Raw),
        Op::LastLength(id) => (id, last.as_slice(), Conversion::Length),
        Op::Advance {
            receiver,
            input,
            unicode,
        } => (
            receiver,
            last.as_slice(),
            Conversion::Advance(receiver, input, unicode),
        ),
        Op::Whole(id) => (id, zero.as_slice(), Conversion::String),
        Op::WholeText(id) => (id, zero.as_slice(), Conversion::Text),
        Op::Index(id) => (id, index.as_slice(), Conversion::Raw),
        Op::Groups(id) => (id, groups.as_slice(), Conversion::Raw),
        Op::GetLength(id) => (id, length.as_slice(), Conversion::Length),
        Op::GetIndex(id, slot) => (
            id,
            index_units(slot, &mut digits).ok_or(Fault::Overflow)?,
            Conversion::Raw,
        ),
    };
    match access::named(host, budget, heap, id, name)? {
        Get::Value(value) => pin!(how.begin(host, budget, heap, value)).await,
        Get::Getter(callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(id),
            args: Arguments::None,
            resume: Resume(After::Get(how)),
        }),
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
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    heap.check_value(value)?;
    match resume.0 {
        After::Get(how) => pin!(how.begin(host, budget, heap, value)).await,
        After::Flags(how, after) => {
            let step = pin!(regexp_get::resume(host, budget, heap, after, Ok(value))).await?;
            pin!(flags(host, budget, heap, how, step)).await
        }
        After::Text(how, after) => {
            let step = pin!(text_primitive::resume(host, budget, heap, after, Ok(value)))
                .await?
                .map_resume(|after| Resume(After::Text(how, after)));
            pin!(how.finish(host, budget, heap, step)).await
        }
        After::Number(how, after) => {
            let step = pin!(primitive::resume(host, budget, heap, after, Ok(value)))
                .await?
                .map_resume(|after| Resume(After::Number(how, after)));
            pin!(how.finish(host, budget, heap, step)).await
        }
        After::Set => Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined))),
    }
}

async fn flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    how: Conversion,
    step: CallStep<regexp_get::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(raw)) = step else {
        return Ok(step.map_resume(|state| Resume(After::Flags(how, state))));
    };
    pin!(how.begin(host, budget, heap, raw)).await
}

/// Advancing the maximum string position can produce exactly 2^53.
pub fn next_index<H>(
    heap: &Heap<H>,
    input: StringId,
    unicode: bool,
    position: f64,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let index = Length::from_number(position).get();
    let next = regexp_index::advance(heap.string(input)?, index, unicode).ok_or(Fault::Overflow)?;
    let number = binary::from_int64(i64::try_from(next).map_err(|_| Fault::Overflow)?);
    Ok(Value::Number(number))
}

fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    value: Value,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    assign_with(host, budget, heap, id, value, (0, 0), |_, _| {
        Ok(Value::Undefined)
    })
}

/// Publish a staged result atomically with an ordinary lastIndex write.
/// A setter suspends before staging. After it returns, the caller must
/// publish the result separately, without repeating the assignment.
pub async fn assign_with<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    value: Value,
    space: (usize, usize),
    stage: impl FnOnce(&mut Budget, &mut Heap<H>) -> Result<Value, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = LAST_INDEX.map(u16::from);
    let key = heap.find(host, budget, &name)?;
    let receiver = Value::Object(id);
    let action = if let Some(key) = key {
        access::prepare_set(
            host,
            budget,
            heap,
            id,
            PropertyKey::String(key),
            value,
            receiver,
        )?
    } else if heap.extensible(id)? {
        // No prototype can own this uninterned, non-virtual name.
        Set::Define {
            object: id,
            descriptor: Descriptor::data(value).into(),
            create: true,
        }
    } else {
        Set::Reject
    };
    budget.check(host)?;
    match action {
        Set::Reject => Ok(CallStep::Complete(TYPE_ERROR)),
        Set::Setter(callee) => Ok(CallStep::Call {
            callee,
            receiver,
            args: Arguments::One(value),
            resume: Resume(After::Set),
        }),
        Set::Define {
            object,
            descriptor,
            create,
        } => {
            let (mut slots, mut units) = space;
            if key.is_none() {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                units = units.checked_add(name.len()).ok_or(Fault::Overflow)?;
            }
            if create {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
            if slots != 0 || units != 0 {
                pin!(heap.reserve(host, budget, slots, units)).await?;
            }
            let mut batch = heap.batch();
            let key = if let Some(key) = key {
                key
            } else {
                batch.intern(host, budget, &name)?
            };
            let result = stage(budget, &mut batch)?;
            let success =
                batch.commit_define(host, budget, object, PropertyKey::String(key), descriptor)?;
            Ok(CallStep::Complete(if success {
                BuiltinStep::Return(result)
            } else {
                TYPE_ERROR
            }))
        }
    }
}
