//! ECMA-262 §24 constructor and iterable initialization shared by all four
//! keyed collections. Every getter, adder and iterator call runs on a VM frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_collection::{CollectionHost, Collections, Kind};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_iterable_entries::{Cursor, Entry, Mode, Progress};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + CollectionHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        match self.0 {
            After::Prototype(kind) => match result {
                Ok(value) => {
                    let target = call.new_target.ok_or(Fault::InvalidState)?;
                    let Some(proto) = jillclimb_constructor_prototype::finish(
                        host,
                        budget,
                        heap,
                        target,
                        value,
                        prototype(kind),
                    )?
                    else {
                        return Ok(CallStep::Complete(TYPE_ERROR));
                    };
                    pin!(initialize(
                        host,
                        budget,
                        heap,
                        tables,
                        kind,
                        proto,
                        call.arg(0)
                    ))
                    .await
                }
                Err(error) => Ok(CallStep::Complete(BuiltinStep::Throw(error))),
            },
            After::Adder(target, kind) => match result {
                Ok(method) => {
                    pin!(open(host, budget, heap, target, kind, method, call.arg(0))).await
                }
                Err(error) => Ok(CallStep::Complete(BuiltinStep::Throw(error))),
            },
            After::Consume(consumer) => consumer.resume(host, budget, heap, result),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prototype(Kind),
    Adder(ObjectId, Kind),
    Consume(Consumer),
}

#[derive(Clone, Copy, Debug)]
enum Consumer {
    Read(Adder, jillclimb_iterable_entries::Resume),
    Added(Adder, Cursor),
}

impl Consumer {
    fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Read(adder, resume) => {
                let progress = resume.resume(host, budget, heap, result)?;
                Ok(adder.consume(progress))
            }
            Self::Added(adder, cursor) => {
                let step = match result {
                    Ok(_) => cursor.advance(host, budget, heap)?,
                    Err(error) => cursor.close(host, budget, heap, BuiltinStep::Throw(error))?,
                };
                Ok(adder.follow(step))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Adder {
    target: ObjectId,
    method: ObjectId,
}

impl Adder {
    fn follow(self, step: CallStep<jillclimb_iterable_entries::Resume>) -> CallStep<Resume> {
        step.map_resume(|r| Resume(After::Consume(Consumer::Read(self, r))))
    }

    /// Keep the original adder even if the iterable replaces it.
    fn consume(self, progress: Progress) -> CallStep<Resume> {
        match progress {
            Progress::Item(cursor, entry) => {
                let args = match entry {
                    Entry::One(item) => Arguments::One(item),
                    Entry::Pair(key, value) => Arguments::Two([key, value]),
                };
                CallStep::Call {
                    callee: self.method,
                    receiver: Value::Object(self.target),
                    args,
                    resume: Resume(After::Consume(Consumer::Added(self, cursor))),
                }
            }
            Progress::Done => CallStep::Complete(BuiltinStep::Return(Value::Object(self.target))),
            Progress::Step(step) => self.follow(step),
        }
    }
}

pub const fn prototype(kind: Kind) -> Intrinsic {
    match kind {
        Kind::Map => Intrinsic::MapPrototype,
        Kind::Set => Intrinsic::SetPrototype,
        Kind::WeakMap => Intrinsic::WeakMapPrototype,
        Kind::WeakSet => Intrinsic::WeakSetPrototype,
    }
}

pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    kind: Kind,
    proto: ObjectId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    heap.check_value(Value::Object(proto))?;
    pin!(tables.reserve_with_object(host, budget, 1, async |meter| {
        pin!(heap.reserve(host, meter, 1, 0)).await
    }))
    .await?;
    let mut batch = heap.batch();
    let object = tables.create(host, budget, kind, |id, meter| {
        batch.create_object(host, meter, ObjectKind::Collection(id), Some(proto))
    })?;
    batch.commit();
    Ok(object)
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    kind: Kind,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    let Some(new_target) = call.new_target else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    let step = pin!(jillclimb_constructor_prototype::begin(
        host,
        budget,
        heap,
        new_target,
        prototype(kind)
    ))
    .await?;
    match step {
        Step::Invoke(step) => Ok(step.map_resume(|()| Resume(After::Prototype(kind)))),
        Step::Ready(proto) => {
            pin!(initialize(
                host,
                budget,
                heap,
                tables,
                kind,
                proto,
                call.arg(0)
            ))
            .await
        }
    }
}

async fn initialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    kind: Kind,
    proto: ObjectId,
    items: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    let target = pin!(create(host, budget, heap, tables, kind, proto)).await?;
    if matches!(items, Value::Null | Value::Undefined) {
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
            target,
        ))));
    }
    let name = if kind.is_set() { b"add" } else { b"set" };
    let step = pin!(jillclimb_proxy_trap::read_named(
        host,
        budget,
        heap,
        target,
        &name.map(u16::from)
    ))
    .await?;
    let CallStep::Complete(BuiltinStep::Return(method)) = step else {
        return Ok(step.map_resume(|()| Resume(After::Adder(target, kind))));
    };
    pin!(open(host, budget, heap, target, kind, method, items)).await
}

async fn open<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    kind: Kind,
    method: Value,
    items: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(method) = method else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    if !heap.kind(method)?.is_callable() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let adder = Adder { target, method };
    let mode = if kind.is_set() {
        Mode::Values
    } else {
        Mode::Entries
    };
    pin!(mode.open(host, budget, heap, items))
        .await
        .map(|step| adder.follow(step))
}
