//! ECMAScript array iteration over live array-like objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{ArrayIteration, Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, Intrinsic};
use length::Length;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Cursor, array_length::Resume),
    Element(Option<Length>),
}

/// The source and position are captured before reading the length.
#[derive(Clone, Copy, Debug)]
struct Cursor {
    iterator: ObjectId,
    source: ObjectId,
    position: Length,
    kind: ArrayIteration,
}

impl Cursor {
    async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: array_length::Step,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            array_length::Step::Length(length) => length,
            array_length::Step::Invoke(step) => {
                return Ok(step.map_resume(|resume| Resume(Phase::Length(self, resume))));
            }
        };
        // A nested next call while reading the length can change the
        // index or clear the source. Change only the slot the spec sets.
        let ObjectKind::ArrayIterator { array, index, kind } = heap.kind(self.iterator)? else {
            return Err(Fault::InvalidState);
        };
        if kind != self.kind || array.is_some_and(|id| id != self.source) {
            return Err(Fault::InvalidState);
        }
        if self.position.get() >= length.get() {
            let exhausted = ObjectKind::ArrayIterator {
                array: None,
                index,
                kind,
            };
            return pin!(publish(
                host,
                budget,
                heap,
                None,
                Some((self.iterator, exhausted))
            ))
            .await;
        }

        let advanced = ObjectKind::ArrayIterator {
            array,
            index: self.position.get().checked_add(1).ok_or(Fault::Overflow)?,
            kind,
        };
        let entry = (kind == ArrayIteration::Entry).then_some(self.position);
        let value = if kind == ArrayIteration::Key {
            Value::Number(self.position.number())
        } else {
            let got = pin!(array_like::element_get(
                host,
                budget,
                heap,
                self.source,
                self.position.get()
            ))
            .await?;
            match got {
                None => Value::Undefined,
                Some(Get::Value(value)) => value,
                Some(Get::Getter(callee)) => {
                    // The getter can advance the iterator or throw. In
                    // either case its caller must not undo this advance.
                    heap.batch()
                        .commit_kind(host, budget, self.iterator, advanced)?;
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(self.source),
                        args: Arguments::None,
                        resume: Resume(Phase::Element(entry)),
                    });
                }
            }
        };
        pin!(publish(
            host,
            budget,
            heap,
            Some(Item { entry, value }),
            Some((self.iterator, advanced))
        ))
        .await
    }
}

struct Item {
    entry: Option<Length>,
    value: Value,
}

/// The Array dispatcher routes keys, values, entries and iterator next here.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
    if method == ArrayMethod::Next {
        let Value::Object(iterator) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::ArrayIterator { array, index, kind } = heap.kind(iterator)? else {
            return Ok(TYPE_ERROR);
        };
        let Some(source) = array else {
            return pin!(publish(host, budget, heap, None, None)).await;
        };
        let cursor = Cursor {
            iterator,
            source,
            position: Length::new(index).ok_or(Fault::InvalidState)?,
            kind,
        };
        // TODO(anp) validate typed array bounds when typed arrays have heap slots.
        let length = pin!(array_length::begin(host, budget, heap, source)).await?;
        return pin!(cursor.read(host, budget, heap, length)).await;
    }
    let kind = if method == ArrayMethod::Values {
        ArrayIteration::Value
    } else if method == ArrayMethod::Keys {
        ArrayIteration::Key
    } else if method == ArrayMethod::Entries {
        ArrayIteration::Entry
    } else {
        return Err(Fault::InvalidState);
    };

    // Create a primitive wrapper and its iterator in one transaction.
    heap.check_value(call.receiver)?;
    let prototype = heap.intrinsic(Intrinsic::ArrayIteratorPrototype)?;
    let slots = if matches!(call.receiver, Value::Object(_)) {
        1
    } else {
        2
    };
    heap.reserve(host, budget, slots, 0).await?;
    let mut batch = heap.batch();
    let array = to_object::to_object_in(host, budget, &mut batch, call.receiver)?
        .ok_or(Fault::InvalidState)?;
    let iterator = batch.create_object(
        host,
        budget,
        ObjectKind::ArrayIterator {
            array: Some(array),
            index: 0,
            kind,
        },
        Some(prototype),
    )?;
    budget.check(host)?;
    batch.commit();
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        iterator,
    ))))
}

/// The caller resumes only guest completions. A failed length read
/// leaves the index alone. A failed element read has already advanced it.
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
    match resume.0 {
        Phase::Length(cursor, resume) => {
            let length = pin!(array_length::resume(host, budget, heap, resume, result)).await?;
            pin!(cursor.read(host, budget, heap, length)).await
        }
        Phase::Element(entry) => {
            budget.charge(host, Resource::Fuel, 1)?;
            let value = match result {
                Ok(value) => value,
                Err(reason) => {
                    heap.check_value(reason)?;
                    return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
                }
            };
            heap.check_value(value)?;
            pin!(publish(
                host,
                budget,
                heap,
                Some(Item { entry, value }),
                None
            ))
            .await
        }
    }
}

async fn publish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    item: Option<Item>,
    update: Option<(ObjectId, ObjectKind)>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let done = item.is_none();
    let Item { entry, mut value } = item.unwrap_or(Item {
        entry: None,
        value: Value::Undefined,
    });
    let (slots, units) = if entry.is_some() {
        array_like::list_capacity(2).ok_or(Fault::Overflow)?
    } else {
        (0, 0)
    };
    heap.reserve(
        host,
        budget,
        slots
            .checked_add(iterator_result::SLOTS)
            .ok_or(Fault::Overflow)?,
        units
            .checked_add(iterator_result::UNITS)
            .ok_or(Fault::Overflow)?,
    )
    .await?;
    let mut batch = heap.batch();
    if let Some(position) = entry {
        value = Value::Object(array_like::array_from_list(
            host,
            budget,
            &mut batch,
            &[Value::Number(position.number()), value],
        )?);
    }
    let result = iterator_result::create(host, budget, &mut batch, value, done)?;
    if let Some((iterator, kind)) = update {
        batch.commit_kind(host, budget, iterator, kind)?;
    } else {
        budget.check(host)?;
        batch.commit();
    }
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        result,
    ))))
}
