//! ECMAScript array iteration over live array-like objects.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{
    ArrayCursor, ArrayIteration, ArrayStep, Batch, Heap, HeapHost, ObjectKind, PendingGetter,
};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Cursor, jillclimb_array_length::Resume),
    Element(PendingGetter<Item>),
}

/// The source and position are captured before reading the length.
#[derive(Clone, Copy, Debug)]
struct Cursor(ArrayCursor);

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
        let advanced = self.0.advance(heap, length)?;
        let item = Item::for_step(&advanced);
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
            let pending = heap.suspend_getter(item)?;
            let mut batch = heap.batch();
            let got = pin!(jillclimb_array_read::get(
                host,
                budget,
                &mut batch,
                &mut self.0.source().into(),
                index
            ))
            .await?;
            match got {
                CallStep::Complete(BuiltinStep::Return(value)) => value,
                step @ (CallStep::Complete(_)
                | CallStep::Call { .. }
                | CallStep::Forward { .. }) => {
                    // Dense Get never tests presence. Advance before any
                    // trap or getter, including one that re-enters or throws.
                    batch.commit_array_step(host, budget, advanced)?;
                    return Ok(step.map_resume(|()| Resume(Phase::Element(pending))));
                }
            }
        } else {
            Value::Undefined
        };
        pin!(publish(host, budget, heap, item, value, Some(advanced))).await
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
    pub fn for_step(step: &ArrayStep) -> Self {
        match step.item() {
            None => Self::Done,
            Some((ArrayIteration::Key, position)) => Self::Key(position),
            Some((ArrayIteration::Value, position)) => Self::Value(position),
            Some((ArrayIteration::Entry, position)) => Self::Entry(position),
        }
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
    if method == ArrayMethod::Next {
        let Value::Object(iterator) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::ArrayIterator { array, .. } = heap.kind(iterator)? else {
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
        let cursor = Cursor(heap.array_cursor(iterator)?);
        if cursor.0.source() != source {
            return Err(Fault::InvalidState);
        }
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
    let iterator = batch.array_iterator(host, budget, array, kind, Some(prototype))?;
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
    heap.check_payer(budget)?;
    match resume.0 {
        Phase::Length(cursor, resume) => {
            cursor.0.check(heap)?;
            let length = pin!(jillclimb_array_length::resume(
                host, budget, heap, resume, result
            ))
            .await?;
            pin!(cursor.read(host, budget, heap, length)).await
        }
        Phase::Element(pending) => {
            let item = pending.enter(heap)?;
            budget.charge_fuel(host, 1).await?;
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
    update: Option<ArrayStep>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(item.reserve(host, budget, heap)).await?;
    let mut batch = heap.batch();
    let result = item.create(host, budget, &mut batch, value)?;
    if let Some(step) = update {
        batch.commit_array_step(host, budget, step)?;
    } else {
        budget.check(host)?;
        batch.commit();
    }
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        result,
    ))))
}
