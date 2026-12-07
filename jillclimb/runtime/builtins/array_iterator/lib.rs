//! ECMAScript array iteration over live array-like objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_read::{Mode, Step};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ArrayIteration, Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Cursor, jillclimb_array_length::Resume),
    Element(Item),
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
        step: jillclimb_array_length::Step,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(length) => length,
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(step.map_resume(|resume| Resume(Phase::Length(self, resume))));
            }
        };
        // A nested next call while reading the length can change the
        // index or clear the source. Change only the slot the spec sets.
        let mut advanced = heap.kind(self.iterator)?;
        let ObjectKind::ArrayIterator { array, kind, .. } = advanced else {
            return Err(Fault::InvalidState);
        };
        if kind != self.kind || array.is_some_and(|id| id != self.source) {
            return Err(Fault::InvalidState);
        }
        let item = Item::advance(&mut advanced, self.position, length)?;
        let value = if let Some(index) = item.element() {
            // An intercepted Get may intern this name. Make room
            // before opening the batch so it can be published with
            // the cursor or rolled back. Single units are immediate.
            if index >= 10 {
                let mut digits = [0; 20];
                let units = jillclimb_heap::index_units(index, &mut digits)
                    .ok_or(Fault::InvalidState)?
                    .len();
                pin!(heap.reserve(host, budget, 1, units)).await?;
            }
            let mut batch = heap.batch();
            let got = pin!(jillclimb_array_read::begin(
                host,
                budget,
                &mut batch,
                self.source,
                index,
                Mode::Dense
            ))
            .await?;
            match got {
                Step::Absent => return Err(Fault::InvalidState),
                Step::Value(value) => value,
                Step::Invoke(step) => {
                    // Dense Get never tests presence. Advance before any
                    // trap or getter, including one that re-enters or throws.
                    batch.commit_kind(host, budget, self.iterator, advanced)?;
                    return Ok(step.map_resume(|_| Resume(Phase::Element(item))));
                }
            }
        } else {
            Value::Undefined
        };
        pin!(publish(
            host,
            budget,
            heap,
            item,
            value,
            Some((self.iterator, advanced))
        ))
        .await
    }
}

/// The iterator's result and optional element read. Typed arrays use
/// the same slot transition with a length from the backing buffer.
#[derive(Clone, Copy, Debug)]
pub enum Item {
    Done,
    Key(Length),
    Value(Length),
    Entry(Length),
}

impl Item {
    /// Update a copy of the current slots using the previously captured
    /// position. The caller publishes the slots with the result or getter.
    pub fn advance<E>(
        slots: &mut ObjectKind,
        position: Length,
        length: Length,
    ) -> Result<Self, Fault<E>> {
        let ObjectKind::ArrayIterator { array, index, kind } = slots else {
            return Err(Fault::InvalidState);
        };
        if position.get() >= length.get() {
            *array = None;
            return Ok(Self::Done);
        }
        *index = position.get().checked_add(1).ok_or(Fault::Overflow)?;
        Ok(match kind {
            ArrayIteration::Key => Self::Key(position),
            ArrayIteration::Value => Self::Value(position),
            ArrayIteration::Entry => Self::Entry(position),
        })
    }

    pub const fn element(self) -> Option<usize> {
        match self {
            Self::Done | Self::Key(_) => None,
            Self::Value(index) | Self::Entry(index) => Some(index.get()),
        }
    }

    pub async fn reserve<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (slots, units) = if matches!(self, Self::Entry(_)) {
            jillclimb_array_like::list_capacity(2).ok_or(Fault::Overflow)?
        } else {
            (0, 0)
        };
        pin!(
            heap.reserve(
                host,
                budget,
                slots
                    .checked_add(jillclimb_iterator_result::SLOTS)
                    .ok_or(Fault::Overflow)?,
                units
                    .checked_add(jillclimb_iterator_result::UNITS)
                    .ok_or(Fault::Overflow)?,
            )
        )
        .await
    }

    /// Stage an optional entry and the result object in a reserved batch.
    pub fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        value: Value,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = match self {
            Self::Done => Value::Undefined,
            Self::Key(index) => Value::Number(index.number()),
            Self::Value(_) => value,
            Self::Entry(index) => Value::Object(jillclimb_array_like::array_from_list(
                host,
                budget,
                batch,
                &[Value::Number(index.number()), value],
            )?),
        };
        jillclimb_iterator_result::create(host, budget, batch, value, matches!(self, Self::Done))
    }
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
            return pin!(publish(
                host,
                budget,
                heap,
                Item::Done,
                Value::Undefined,
                None
            ))
            .await;
        };
        let cursor = Cursor {
            iterator,
            source,
            position: Length::new(index).ok_or(Fault::InvalidState)?,
            kind,
        };
        // Typed array iteration requires a current buffer witness. Never
        // substitute the user-visible length property for this check.
        if matches!(heap.kind(source)?, ObjectKind::TypedArray { .. }) {
            return Err(Fault::Unsupported);
        }
        let length = pin!(jillclimb_array_length::begin(host, budget, heap, source)).await?;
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
    pin!(heap.reserve(host, budget, slots, 0)).await?;
    let mut batch = heap.batch();
    let array = jillclimb_to_object::to_object_in(host, budget, &mut batch, call.receiver)?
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
            let length = pin!(jillclimb_array_length::resume(
                host, budget, heap, resume, result
            ))
            .await?;
            pin!(cursor.read(host, budget, heap, length)).await
        }
        Phase::Element(item) => {
            budget.charge(host, Resource::Fuel, 1)?;
            let value = match result {
                Ok(value) => value,
                Err(reason) => {
                    heap.check_value(reason)?;
                    return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
                }
            };
            heap.check_value(value)?;
            pin!(publish(host, budget, heap, item, value, None)).await
        }
    }
}

async fn publish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    item: Item,
    value: Value,
    update: Option<(ObjectId, ObjectKind)>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(item.reserve(host, budget, heap)).await?;
    let mut batch = heap.batch();
    let result = item.create(host, budget, &mut batch, value)?;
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
