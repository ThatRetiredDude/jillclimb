//! ECMA-262 §24.2 algebra over a Set and a set-like object.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use collection::{CollectionHost, CollectionId, CollectionIterator, Collections, Kind, Mode};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use iterator_record::{Progress, Record};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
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
        H: HeapHost + CollectionHost,
    {
        let Value::Object(other) = other else {
            return Ok(TYPE_ERROR);
        };
        let task = Task {
            method: self,
            source,
            other,
        };
        let resume = Resume {
            task,
            stage: Stage::Query(Query::Size(None)),
        };
        match access::named(host, budget, heap, other, &b"size".map(u16::from))? {
            Get::Getter(callee) => Ok(resume.getter(callee)),
            Get::Value(value) => pin!(resume.resume(host, budget, heap, tables, Ok(value))).await,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    task: Task,
    stage: Stage,
}

impl Resume {
    const fn getter(self, callee: ObjectId) -> CallStep<Self> {
        CallStep::Call {
            callee,
            receiver: Value::Object(self.task.other),
            args: Arguments::None,
            resume: self,
        }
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
        H: HeapHost + CollectionHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let task = self.task;
        let value = match result {
            Ok(value) => value,
            Err(e) => return Ok(CallStep::Complete(BuiltinStep::Throw(e))),
        };
        match self.stage {
            Stage::Member(scan, entry) => {
                pin!(task.accept_member(
                    host,
                    budget,
                    tables,
                    scan,
                    entry,
                    coerce::to_boolean(heap, value)?,
                ))
                .await
            }
            Stage::Query(query) => {
                pin!(Self::query(task, host, budget, heap, tables, query, value)).await
            }
            Stage::Visit(visit) => {
                pin!(Self::visit(task, host, budget, heap, tables, visit, value)).await
            }
        }
    }

    async fn visit<H>(
        task: Task,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tables: &mut Collections<H>,
        visit: Visit,
        value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + CollectionHost,
    {
        match visit {
            Visit::Open(mut output, r) => {
                let progress = r.resume(host, budget, heap, Ok(value))?;
                let Progress::Opened(record) = progress else {
                    return task.pending(progress, |r| Visit::Open(output, r));
                };
                if matches!(task.method, Method::Union | Method::SymmetricDifference) {
                    // GetIteratorFromMethod includes reading next. Both
                    // calls can mutate the receiver before the copy.
                    output = Some(pin!(copy(host, budget, heap, tables, task.source)).await?);
                }
                task.step(host, budget, heap, Keys { record, output })
            }
            Visit::Step(keys, r) => match r.resume(host, budget, heap, Ok(value))? {
                Progress::Value(entry) => {
                    pin!(task.key(host, budget, heap, tables, keys, entry)).await
                }
                Progress::Done => finish(tables, keys.output),
                Progress::Step(step) => Ok(step.map_resume(|r| Self {
                    task,
                    stage: Stage::Visit(Visit::Step(keys, r)),
                })),
                Progress::Opened(_) => Err(Fault::InvalidState),
            },
            Visit::Close(r) => task.pending(r.resume(host, budget, heap, Ok(value))?, Visit::Close),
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
        H: HeapHost + CollectionHost,
    {
        // GetSetRecord orders size conversion, has and keys before
        // comparing sizes. Each read can suspend on a guest getter.
        loop {
            let get = match query {
                Query::Size(resume) => {
                    let step = pin!(coerce_size(host, budget, heap, value, resume)).await?;
                    let CallStep::Complete(BuiltinStep::Return(raw)) = step else {
                        return Ok(step.map_resume(|r| Self {
                            task,
                            stage: Stage::Query(Query::Size(Some(r))),
                        }));
                    };
                    let Some(number) = coerce::to_number(host, budget, heap, raw)? else {
                        return Ok(TYPE_ERROR);
                    };
                    if number.is_nan() {
                        return Ok(TYPE_ERROR);
                    }
                    // Saturation preserves every comparison with a u32 Set size,
                    // including +Infinity, and truncates (-1, 0) to zero.
                    let size = binary::to_integer_saturating(number);
                    if size < 0 {
                        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
                    }
                    query = Query::Has(size);
                    access::named(host, budget, heap, task.other, &b"has".map(u16::from))?
                }
                Query::Has(size) => {
                    let Value::Object(has) = value else {
                        return Ok(TYPE_ERROR);
                    };
                    if !heap.kind(has)?.is_callable() {
                        return Ok(TYPE_ERROR);
                    }
                    query = Query::Keys(size, has);
                    access::named(host, budget, heap, task.other, &b"keys".map(u16::from))?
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
            match get {
                Get::Getter(callee) => {
                    return Ok(Self {
                        task,
                        stage: Stage::Query(query),
                    }
                    .getter(callee));
                }
                Get::Value(data) => value = data,
            }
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
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + CollectionHost,
    {
        let size = i64::from(tables.size(self.source)?);
        let iterate_receiver = match self.method {
            Method::Subset if size > other.size => return Ok(CallStep::Complete(FALSE)),
            Method::Superset if size < other.size => return Ok(CallStep::Complete(FALSE)),
            Method::Subset => true,
            Method::Union | Method::SymmetricDifference | Method::Superset => false,
            Method::Disjoint | Method::Difference | Method::Intersection => size <= other.size,
        };
        let mut source = self.source;
        let mut output = None;
        if self.method == Method::Difference {
            // Difference snapshots the receiver before even opening the
            // other iterator. The has path walks that frozen copy.
            source = pin!(copy(host, budget, heap, tables, source)).await?;
            output = Some(source);
        } else if self.method == Method::Intersection {
            let proto = heap.intrinsic(Intrinsic::SetPrototype)?;
            let obj = pin!(collection_constructor::create(
                host,
                budget,
                heap,
                tables,
                Kind::Set,
                proto
            ))
            .await?;
            let ObjectKind::Collection(id) = heap.kind(obj)? else {
                return Err(Fault::InvalidState);
            };
            output = Some(id);
        }
        if iterate_receiver {
            let scan = Scan {
                cursor: CollectionIterator::new(source, Mode::Values),
                has: other.has,
                output,
            };
            self.member(host, budget, tables, scan)
        } else {
            let progress = Record::from_method(
                host,
                budget,
                heap,
                Value::Object(self.other),
                Value::Object(other.keys),
            )?;
            self.pending(progress, |r| Visit::Open(output, r))
        }
    }

    async fn accept_member<H>(
        self,
        host: &H,
        budget: &mut Budget,
        tables: &mut Collections<H>,
        scan: Scan,
        entry: Value,
        present: bool,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: CollectionHost,
    {
        match self.method {
            Method::Disjoint | Method::Subset => {
                if present == (self.method == Method::Disjoint) {
                    return Ok(CallStep::Complete(FALSE));
                }
            }
            Method::Difference => {
                if present {
                    tables.delete(host, budget, scan.cursor.collection(), entry)?;
                }
            }
            Method::Intersection => {
                if present {
                    let id = scan.output.ok_or(Fault::InvalidState)?;
                    pin!(tables.set(host, budget, id, entry, entry)).await?;
                }
            }
            Method::Union | Method::SymmetricDifference | Method::Superset => {
                return Err(Fault::InvalidState);
            }
        }
        self.member(host, budget, tables, scan)
    }

    fn member<H>(
        self,
        host: &H,
        budget: &mut Budget,
        tables: &Collections<H>,
        mut scan: Scan,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: CollectionHost,
    {
        let Some((entry, _)) = tables.next(host, budget, &mut scan.cursor)? else {
            return finish(tables, scan.output);
        };
        Ok(CallStep::Call {
            callee: scan.has,
            receiver: Value::Object(self.other),
            args: Arguments::One(entry),
            resume: Resume {
                task: self,
                stage: Stage::Member(scan, entry),
            },
        })
    }

    fn step<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        keys: Keys,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.pending(keys.record.step(host, budget, heap)?, |r| {
            Visit::Step(keys, r)
        })
    }

    async fn key<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        tables: &mut Collections<H>,
        keys: Keys,
        entry: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + CollectionHost,
    {
        heap.check_value(entry)?;
        let change = match self.method {
            Method::Union => Change::Add,
            Method::Difference => Change::Delete,
            Method::Intersection => {
                if tables.get(host, budget, self.source, entry)?.is_some() {
                    Change::Add
                } else {
                    Change::None
                }
            }
            Method::SymmetricDifference => {
                if tables.get(host, budget, self.source, entry)?.is_some() {
                    Change::Delete
                } else {
                    Change::Add
                }
            }
            Method::Disjoint | Method::Superset => {
                let present = tables.get(host, budget, self.source, entry)?.is_some();
                if present == (self.method == Method::Disjoint) {
                    return self
                        .pending(keys.record.close(host, budget, heap, FALSE)?, Visit::Close);
                }
                Change::None
            }
            Method::Subset => return Err(Fault::InvalidState),
        };
        match change {
            Change::None => {}
            Change::Add => {
                let id = keys.output.ok_or(Fault::InvalidState)?;
                pin!(tables.set(host, budget, id, entry, entry)).await?;
            }
            Change::Delete => {
                let id = keys.output.ok_or(Fault::InvalidState)?;
                tables.delete(host, budget, id, entry)?;
            }
        }
        self.step(host, budget, heap, keys)
    }

    fn pending<E>(
        self,
        progress: Progress,
        stage: impl FnOnce(iterator_record::Resume) -> Visit,
    ) -> Result<CallStep<Resume>, Fault<E>> {
        let Progress::Step(step) = progress else {
            return Err(Fault::InvalidState);
        };
        Ok(step.map_resume(|r| Resume {
            task: self,
            stage: Stage::Visit(stage(r)),
        }))
    }
}

#[derive(Clone, Copy, Debug)]
enum Query {
    Size(Option<primitive::Resume>),
    Has(i64),
    Keys(i64, ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Query(Query),
    Visit(Visit),
    Member(Scan, Value),
}
#[derive(Clone, Copy, Debug)]
enum Visit {
    Open(Option<CollectionId>, iterator_record::Resume),
    Step(Keys, iterator_record::Resume),
    Close(iterator_record::Resume),
}

struct Other {
    size: i64,
    has: ObjectId,
    keys: ObjectId,
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    cursor: CollectionIterator,
    has: ObjectId,
    output: Option<CollectionId>,
}

#[derive(Clone, Copy, Debug)]
struct Keys {
    record: Record,
    output: Option<CollectionId>,
}

enum Change {
    None,
    Add,
    Delete,
}

async fn coerce_size<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    resume: Option<primitive::Resume>,
) -> Result<CallStep<primitive::Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(r) = resume {
        pin!(primitive::resume(host, budget, heap, r, Ok(value))).await
    } else {
        pin!(primitive::begin(
            host,
            budget,
            heap,
            value,
            primitive::Hint::Number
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
    H: HeapHost + CollectionHost,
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
    let mut batch = heap.batch();
    let id = tables.copy_set(host, budget, source, |id, meter| {
        batch.create_object(host, meter, ObjectKind::Collection(id), Some(prototype))
    })?;
    batch.commit();
    Ok(id)
}

fn finish<H>(
    tables: &Collections<H>,
    output: Option<CollectionId>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: CollectionHost,
{
    let value = if let Some(id) = output {
        Value::Object(tables.owner(id)?)
    } else {
        Value::Boolean(true)
    };
    Ok(CallStep::Complete(BuiltinStep::Return(value)))
}
