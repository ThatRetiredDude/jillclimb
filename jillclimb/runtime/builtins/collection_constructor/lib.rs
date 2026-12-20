//! ECMA-262 §24 constructor and iterable initialization shared by all four
//! keyed collections. Every getter, adder and iterator call runs on a VM frame.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_collection::{CollectionAccess, Collections, Kind};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_iterable_entries::{Cursor, Entry, Progress, Source};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

impl Resume {
    pub const fn preserves_throw(&self) -> bool {
        matches!(&self.0, After::Consume(Consumer::Read(_, next)) if next.preserves_throw())
    }

    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        heap.check_payer(budget)?;
        heap.check_collections(tables)?;
        match self.0 {
            After::Prototype(_, _, lookup) => lookup.check_heap(heap)?,
            After::Adder(owner, ..) => owner.enter(heap)?,
            // The iterable cursor checks its own heap before advancing.
            After::Consume(_) => {}
        }
        budget.charge_fuel(host, 1).await?;
        match self.0 {
            After::Prototype(kind, items, lookup) => match result {
                Ok(value) => {
                    let Some(proto) = lookup.finish(host, budget, heap, value)? else {
                        return Ok(CallStep::Complete(TYPE_ERROR));
                    };
                    pin!(initialize(host, budget, heap, tables, kind, proto, items)).await
                }
                Err(error) => Ok(CallStep::Complete(BuiltinStep::Throw(error))),
            },
            After::Adder(_, target, kind, items) => match result {
                Ok(method) => pin!(open(host, budget, heap, target, kind, method, items)).await,
                Err(error) => Ok(CallStep::Complete(BuiltinStep::Throw(error))),
            },
            After::Consume(consumer) => consumer.resume(host, budget, heap, result),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prototype(Kind, Value, jillclimb_constructor_prototype::Lookup),
    Adder(jillclimb_heap::PendingGetter<()>, ObjectId, Kind, Value),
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
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    heap.check_value(Value::Object(proto))?;
    pin!(tables.reserve_with_object(host, budget, 1, async |meter| {
        pin!(heap.reserve(host, meter, 1, 0)).await
    }))
    .await?;
    heap.batch()
        .collections(tables)?
        .create(host, budget, kind, proto)
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    kind: Kind,
    new_target: ObjectId,
    items: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    heap.check_collections(tables)?;
    let step = pin!(jillclimb_constructor_prototype::begin(
        host,
        budget,
        heap,
        new_target,
        prototype(kind)
    ))
    .await?;
    match step {
        Step::Invoke(step) => {
            Ok(step.map_resume(|lookup| Resume(After::Prototype(kind, items, lookup))))
        }
        Step::Ready(proto) => {
            pin!(initialize(host, budget, heap, tables, kind, proto, items)).await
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
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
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
        let owner = heap.suspend_getter(())?;
        return Ok(step.map_resume(|()| Resume(After::Adder(owner, target, kind, items))));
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
    let source = if kind.is_set() {
        Source::values(heap, items)?
    } else {
        Source::entries(heap, items)?
    };
    pin!(source.open(host, budget, heap))
        .await
        .map(|step| adder.follow(step))
}
