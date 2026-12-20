//! Object.groupBy and Object.fromEntries. Convert each key after reading
//! its value and create an own data property, bypassing inherited setters.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, ObjectMethod};
use jillclimb_iterable_entries::{Cursor, Entry, Progress, Source};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Stage>);

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(self.0.enter(heap), Ok(Stage::Items(_, next)) if next.preserves_throw())
    }

    pub const fn owner(&self) -> PendingGetter<()> {
        self.0.owner()
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Items(ObjectId, jillclimb_iterable_entries::Resume),
    Key(Input, jillclimb_text_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    target: ObjectId,
    cursor: Cursor,
    value: Value,
}

impl Input {
    async fn convert<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: Key,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = match key {
            Key::New(value) => {
                pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?
            }
            Key::Continue(r, result) => {
                pin!(jillclimb_text_primitive::resume(
                    host, budget, heap, r, result
                ))
                .await?
            }
        };
        let CallStep::Complete(outcome) = step else {
            return suspend(heap, step.map_resume(|r| Stage::Key(self, r)));
        };
        let BuiltinStep::Return(value) = outcome else {
            let step = self.cursor.close(host, budget, heap, outcome)?;
            return follow(heap, self.target, step);
        };
        pin!(self.insert(host, budget, heap, value)).await?;
        let step = self.cursor.advance(host, budget, heap)?;
        follow(heap, self.target, step)
    }

    async fn insert<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: Value,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let key = pin!(jillclimb_coerce::to_property_key(host, budget, heap, key)).await?;
        let current = heap.own(host, budget, self.target, key)?;
        if !self.cursor.grouping() {
            if current.is_none() {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
            }
            if heap.define(
                host,
                budget,
                self.target,
                key,
                Descriptor::data(self.value).into(),
            )? {
                return Ok(());
            }
            return Err(Fault::InvalidState);
        }
        if let Some(desc) = current {
            let Kind::Data { value, .. } = desc.kind else {
                return Err(Fault::InvalidState);
            };
            pin!(jillclimb_iterable_entries::append(
                host, budget, heap, value, self.value
            ))
            .await
        } else {
            pin!(self.new_group(host, budget, heap, key)).await
        }
    }

    async fn new_group<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: PropertyKey,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_value(self.value)?;
        let (slots, units) = jillclimb_array_like::list_capacity(1).ok_or(Fault::Overflow)?;
        pin!(heap.reserve(
            host,
            budget,
            slots.checked_add(1).ok_or(Fault::Overflow)?,
            units,
        ))
        .await?;
        let mut batch = heap.batch();
        let array = jillclimb_array_like::array_from_list(host, budget, &mut batch, &[self.value])?;
        if !batch.commit_define(
            host,
            budget,
            self.target,
            key,
            Descriptor::data(Value::Object(array)).into(),
        )? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

enum Key {
    New(Value),
    Continue(jillclimb_text_primitive::Resume, Result<Value, Value>),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let items = call.arg(0);
    if call.new_target.is_some() || matches!(items, Value::Null | Value::Undefined) {
        return Ok(TYPE_ERROR);
    }
    let (source, proto) = if method == ObjectMethod::FromEntries {
        (
            Source::entries(heap, items)?,
            Some(heap.intrinsic(Intrinsic::ObjectPrototype)?),
        )
    } else if method == ObjectMethod::GroupBy {
        let Some(source) = Source::group_by(heap, items, call.arg(1))? else {
            return Ok(TYPE_ERROR);
        };
        (source, None)
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let target = heap.create_object(host, budget, ObjectKind::Ordinary, proto)?;
    let step = pin!(source.open(host, budget, heap)).await?;
    follow(heap, target, step)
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
    let (input, key) = match resume.0.enter(heap)? {
        Stage::Items(target, r) => match r.resume(host, budget, heap, result)? {
            Progress::Step(step) => return follow(heap, target, step),
            Progress::Done => {
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                    target,
                ))));
            }
            Progress::Item(cursor, Entry::Pair(key, value)) => (
                Input {
                    target,
                    cursor,
                    value,
                },
                Key::New(key),
            ),
            Progress::Item(_, Entry::One(_)) => return Err(Fault::InvalidState),
        },
        Stage::Key(input, r) => (input, Key::Continue(r, result)),
    };
    pin!(input.convert(host, budget, heap, key)).await
}

fn follow<H>(
    heap: &mut Heap<H>,
    target: ObjectId,
    step: CallStep<jillclimb_iterable_entries::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    suspend(heap, step.map_resume(|r| Stage::Items(target, r)))
}

/// Guest calls release the heap borrow. Keep the hidden target and every
/// saved iterator or key-conversion handle together until reentry.
fn suspend<H>(
    heap: &mut Heap<H>,
    step: CallStep<Stage>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let stage = match step {
        CallStep::Complete(outcome) => return Ok(CallStep::Complete(outcome)),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let pending = heap.suspend_getter(stage)?;
    Ok(step.map_resume(|_| Resume(pending)))
}
