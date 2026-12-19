//! ECMA-262 §24.2 algebra over a Set and a set-like object.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_collection::{
    CollectionAccess, CollectionId, CollectionIterator, CollectionSlot, Collections, KeyedTables,
    Kind, Mode,
};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_iterator_record::{Acquisition, Progress, Record};
use jillclimb_policy::{Budget, Cancellation, Fault, Host};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Stage> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
const FALSE: BuiltinStep = BuiltinStep::Return(Value::Boolean(false));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Union,
    Difference,
    SymmetricDifference,
    Intersection,
    Disjoint,
    Subset,
    Superset,
}

impl Method {
    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        source: CollectionId,
        other: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        heap.check_payer(budget)?;
        heap.check_collections(tables)?;
        if tables.kind(source)? != Kind::Set
            || heap.kind(tables.owner(source)?)? != ObjectKind::Collection(source)
        {
            return Err(Fault::InvalidState);
        }
        let Value::Object(other) = other else {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        };
        let task = Task {
            method: self,
            source,
            other,
        };
        let resume = Resume(heap.suspend_getter(Stage::Query(task, Query::Size(None)))?);
        let step = pin!(jillclimb_proxy_trap::read_named(
            host,
            budget,
            heap,
            other,
            &b"size".map(u16::from)
        ))
        .await?;
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|()| resume));
        };
        pin!(resume.resume(host, budget, heap, tables, Ok(value))).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(jillclimb_heap::PendingGetter<Stage>);

impl Resume {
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
        let stage = self.0.enter(heap)?;
        heap.check_payer(budget)?;
        heap.check_collections(tables)?;
        budget.charge_fuel(host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(e) => return Ok(CallStep::Complete(BuiltinStep::Throw(e))),
        };
        let step = match stage {
            Stage::Member(scan, entry) => {
                pin!(scan.accept(
                    host,
                    budget,
                    heap,
                    tables,
                    entry,
                    jillclimb_coerce::to_boolean(heap, value)?,
                ))
                .await
            }
            Stage::Query(task, query) => {
                pin!(Stage::query(task, host, budget, heap, tables, query, value)).await
            }
            Stage::Visit(visit) => {
                pin!(Stage::visit(host, budget, heap, tables, visit, value)).await
            }
        }?;
        let next = match step {
            CallStep::Complete(result) => return Ok(CallStep::Complete(result)),
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
        };
        let pending = heap.suspend_getter(next)?;
        Ok(step.map_resume(|_| Self(pending)))
    }
}

impl Stage {
    async fn visit<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        visit: Visit,
        value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        match visit {
            Visit::Open(open, r) => {
                let progress = r.resume(host, budget, heap, Ok(value))?;
                let record = match progress {
                    Acquisition::Opened(record) => record,
                    Acquisition::Step(step) => {
                        return Ok(step.map_resume(|r| Self::Visit(Visit::Open(open, r))));
                    }
                };
                // GetIteratorFromMethod includes reading next. Both
                // calls can mutate the receiver before the copy.
                let method = match open {
                    Open::Ready(method) => KeyMethod::Ready(method),
                    Open::Copy(source, method) => {
                        let output = pin!(copy(host, budget, heap, tables, source)).await?;
                        match method {
                            CopyMethod::Union => KeyMethod::Union(output),
                            CopyMethod::SymmetricDifference => {
                                KeyMethod::SymmetricDifference { source, output }
                            }
                        }
                    }
                };
                Keys { record, method }.step(host, budget, heap)
            }
            Visit::Step(keys, r) => match r.resume(host, budget, heap, Ok(value))? {
                Progress::Value(entry) => {
                    pin!(keys.accept(host, budget, heap, tables, entry)).await
                }
                Progress::Done => finish(tables, keys.method.output()),
                Progress::Step(step) => Ok(step.map_resume(|r| Self::Visit(Visit::Step(keys, r)))),
            },
            Visit::Close(r) => Ok(r
                .resume(host, budget, heap, Ok(value))?
                .map_resume(|r| Self::Visit(Visit::Close(r)))),
        }
    }

    async fn query<H>(
        task: Task,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        mut query: Query,
        mut value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        // GetSetRecord orders size conversion, has and keys before
        // comparing sizes. Each read can suspend on a getter or trap.
        let has_name = b"has".map(u16::from);
        let keys_name = b"keys".map(u16::from);
        loop {
            let name: &[u16] = match query {
                Query::Size(resume) => {
                    let step = pin!(coerce_size(host, budget, heap, value, resume)).await?;
                    let CallStep::Complete(BuiltinStep::Return(raw)) = step else {
                        return Ok(step.map_resume(|r| Self::Query(task, Query::Size(Some(r)))));
                    };
                    let Some(number) = jillclimb_coerce::to_number(host, budget, heap, raw)? else {
                        return Ok(TYPE_ERROR);
                    };
                    if number.is_nan() {
                        return Ok(TYPE_ERROR);
                    }
                    // Saturation preserves every comparison with a u32 Set size,
                    // including +Infinity, and truncates (-1, 0) to zero.
                    let size = jillclimb_binary::to_integer_saturating(number);
                    if size < 0 {
                        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
                    }
                    query = Query::Has(size);
                    &has_name
                }
                Query::Has(size) => {
                    let Value::Object(has) = value else {
                        return Ok(TYPE_ERROR);
                    };
                    if !heap.kind(has)?.is_callable() {
                        return Ok(TYPE_ERROR);
                    }
                    query = Query::Keys(size, has);
                    &keys_name
                }
                Query::Keys(size, has) => {
                    let Value::Object(keys) = value else {
                        return Ok(TYPE_ERROR);
                    };
                    if !heap.kind(keys)?.is_callable() {
                        return Ok(TYPE_ERROR);
                    }
                    let other = Other { size, has, keys };
                    return pin!(task.start(host, budget, heap, tables, other)).await;
                }
            };
            let step = pin!(jillclimb_proxy_trap::read_named(
                host, budget, heap, task.other, name
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(data)) = step else {
                return Ok(step.map_resume(|()| Self::Query(task, query)));
            };
            value = data;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Task {
    method: Method,
    source: CollectionId,
    other: ObjectId,
}

impl Task {
    async fn start<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        other: Other,
    ) -> Result<CallStep<Stage>, Fault<H::Error>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        let size = i64::from(tables.size(self.source)?);
        let source = self.source;
        let members = |tables: &Collections<H>, budget: &mut Budget, id, method| {
            Scan {
                cursor: tables.iterator(id, Mode::Values)?.1,
                receiver: self.other,
                has: other.has,
                method,
            }
            .step(host, budget, tables)
        };
        let open = match self.method {
            Method::Subset if size > other.size => return Ok(CallStep::Complete(FALSE)),
            Method::Superset if size < other.size => return Ok(CallStep::Complete(FALSE)),
            Method::Subset => {
                return members(tables, budget, source, MemberMethod::Subset);
            }
            Method::Superset => Open::Ready(Prepared::Superset(source)),
            Method::Union => Open::Copy(source, CopyMethod::Union),
            Method::SymmetricDifference => Open::Copy(source, CopyMethod::SymmetricDifference),
            Method::Disjoint if size <= other.size => {
                return members(tables, budget, source, MemberMethod::Disjoint);
            }
            Method::Disjoint => Open::Ready(Prepared::Disjoint(source)),
            Method::Difference => {
                // Difference snapshots the receiver before even opening the
                // other iterator. The has path walks that frozen copy.
                let output = pin!(copy(host, budget, heap, tables, source)).await?;
                if size <= other.size {
                    return members(tables, budget, output, MemberMethod::Difference);
                }
                Open::Ready(Prepared::Difference(output))
            }
            Method::Intersection => {
                let proto = heap.intrinsic(Intrinsic::SetPrototype)?;
                let obj = pin!(jillclimb_collection_constructor::create(
                    host,
                    budget,
                    heap,
                    tables,
                    Kind::Set,
                    proto
                ))
                .await?;
                let ObjectKind::Collection(output) = heap.kind(obj)? else {
                    return Err(Fault::InvalidState);
                };
                if size <= other.size {
                    return members(tables, budget, source, MemberMethod::Intersection(output));
                }
                Open::Ready(Prepared::Intersection { source, output })
            }
        };
        let progress = Record::from_method(
            host,
            budget,
            heap,
            Value::Object(self.other),
            Value::Object(other.keys),
        )?;
        Ok(progress.map_resume(|r| Stage::Visit(Visit::Open(open, r))))
    }
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    cursor: CollectionIterator,
    receiver: ObjectId,
    has: ObjectId,
    method: MemberMethod,
}

impl Scan {
    async fn accept<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        tables: &mut Collections<H>,
        entry: Value,
        present: bool,
    ) -> Result<CallStep<Stage>, Fault<H::CollectionError>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        match self.method {
            MemberMethod::Disjoint | MemberMethod::Subset => {
                if present == matches!(self.method, MemberMethod::Disjoint) {
                    return Ok(CallStep::Complete(FALSE));
                }
            }
            MemberMethod::Difference => {
                if present {
                    tables.delete(host, budget, self.cursor.collection(), entry)?;
                }
            }
            MemberMethod::Intersection(id) => {
                if present {
                    pin!(
                        heap.collection_insertion(tables, id, entry, entry)?
                            .put(host, budget)
                    )
                    .await?;
                }
            }
        }
        self.step(host, budget, tables)
    }

    fn step<B, E>(
        mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        tables: &KeyedTables<B, E>,
    ) -> Result<CallStep<Stage>, Fault<E>>
    where
        B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
    {
        let Some((entry, _)) = tables.next(host, budget, &mut self.cursor)? else {
            let output = match self.method {
                MemberMethod::Disjoint | MemberMethod::Subset => None,
                MemberMethod::Difference => Some(self.cursor.collection()),
                MemberMethod::Intersection(id) => Some(id),
            };
            return finish(tables, output);
        };
        Ok(CallStep::Call {
            callee: self.has,
            receiver: Value::Object(self.receiver),
            args: Arguments::One(entry),
            resume: Stage::Member(self, entry),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum MemberMethod {
    Disjoint,
    Subset,
    Difference,
    Intersection(CollectionId),
}

#[derive(Clone, Copy, Debug)]
struct Keys {
    record: Record,
    method: KeyMethod,
}

impl Keys {
    fn step<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<CallStep<Stage>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(self
            .record
            .step(host, budget, heap)?
            .map_resume(|r| Stage::Visit(Visit::Step(self, r))))
    }

    async fn accept<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        tables: &mut Collections<H>,
        entry: Value,
    ) -> Result<CallStep<Stage>, Fault<H::Error>>
    where
        H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        heap.check_value(entry)?;
        let change = match self.method {
            KeyMethod::Union(id) => Change::Add(id),
            KeyMethod::Ready(Prepared::Difference(id)) => Change::Delete(id),
            KeyMethod::Ready(Prepared::Intersection { source, output }) => {
                if tables.get(host, budget, source, entry)?.is_some() {
                    Change::Add(output)
                } else {
                    Change::None
                }
            }
            KeyMethod::SymmetricDifference { source, output } => {
                if tables.get(host, budget, source, entry)?.is_some() {
                    Change::Delete(output)
                } else {
                    Change::Add(output)
                }
            }
            KeyMethod::Ready(Prepared::Disjoint(source) | Prepared::Superset(source)) => {
                let present = tables.get(host, budget, source, entry)?.is_some();
                if present == matches!(self.method, KeyMethod::Ready(Prepared::Disjoint(_))) {
                    return Ok(self
                        .record
                        .close(host, budget, heap, FALSE)?
                        .map_resume(|r| Stage::Visit(Visit::Close(r))));
                }
                Change::None
            }
        };
        match change {
            Change::None => {}
            Change::Add(id) => {
                pin!(
                    heap.collection_insertion(tables, id, entry, entry)?
                        .put(host, budget)
                )
                .await?;
            }
            Change::Delete(id) => {
                tables.delete(host, budget, id, entry)?;
            }
        }
        self.step(host, budget, heap)
    }
}

#[derive(Clone, Copy, Debug)]
enum KeyMethod {
    Ready(Prepared),
    Union(CollectionId),
    SymmetricDifference {
        source: CollectionId,
        output: CollectionId,
    },
}

impl KeyMethod {
    const fn output(self) -> Option<CollectionId> {
        match self {
            Self::Ready(Prepared::Disjoint(_) | Prepared::Superset(_)) => None,
            Self::Union(output)
            | Self::Ready(Prepared::Difference(output) | Prepared::Intersection { output, .. })
            | Self::SymmetricDifference { output, .. } => Some(output),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Open {
    Copy(CollectionId, CopyMethod),
    Ready(Prepared),
}

#[derive(Clone, Copy, Debug)]
enum CopyMethod {
    Union,
    SymmetricDifference,
}

/// These operations have every collection they need before calling keys.
#[derive(Clone, Copy, Debug)]
enum Prepared {
    Disjoint(CollectionId),
    Superset(CollectionId),
    Difference(CollectionId),
    Intersection {
        source: CollectionId,
        output: CollectionId,
    },
}

#[derive(Clone, Copy, Debug)]
enum Query {
    Size(Option<jillclimb_primitive::Resume>),
    Has(i64),
    Keys(i64, ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Query(Task, Query),
    Visit(Visit),
    Member(Scan, Value),
}
#[derive(Clone, Copy, Debug)]
enum Visit {
    Open(Open, jillclimb_iterator_record::Opening),
    Step(Keys, jillclimb_iterator_record::Resume),
    Close(jillclimb_iterator_record::Closing),
}

struct Other {
    size: i64,
    has: ObjectId,
    keys: ObjectId,
}

enum Change {
    None,
    Add(CollectionId),
    Delete(CollectionId),
}

async fn coerce_size<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    resume: Option<jillclimb_primitive::Resume>,
) -> Result<CallStep<jillclimb_primitive::Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(r) = resume {
        pin!(jillclimb_primitive::resume(
            host,
            budget,
            heap,
            r,
            Ok(value)
        ))
        .await
    } else {
        pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            value,
            jillclimb_primitive::Hint::Number
        ))
        .await
    }
}

async fn copy<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    source: CollectionId,
) -> Result<CollectionId, Fault<H::Error>>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    let size = usize::try_from(tables.size(source)?).map_err(|_| Fault::Overflow)?;
    let slots = size.checked_add(1).ok_or(Fault::Overflow)?;
    let prototype = heap.intrinsic(Intrinsic::SetPrototype)?;
    pin!(
        tables.reserve_with_object(host, budget, slots, async |meter| {
            pin!(heap.reserve(host, meter, 1, 0)).await
        })
    )
    .await?;
    heap.batch()
        .collections(tables)?
        .copy_set(host, budget, source, prototype)
}

fn finish<B, E>(
    tables: &KeyedTables<B, E>,
    output: Option<CollectionId>,
) -> Result<CallStep<Stage>, Fault<E>>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    let value = if let Some(id) = output {
        Value::Object(tables.owner(id)?)
    } else {
        Value::Boolean(true)
    };
    Ok(CallStep::Complete(BuiltinStep::Return(value)))
}
