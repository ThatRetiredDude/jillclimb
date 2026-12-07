//! Keyed collection built-ins and explicit guest continuations.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_collection::{
    CollectionHost, CollectionId, CollectionIterator, Collections, Kind, Mode, canonical_key,
};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Builtin, CollectionMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Stage);

#[derive(Clone, Copy, Debug)]
enum Stage {
    Construct(jillclimb_collection_constructor::Resume),
    Weak(jillclimb_weak_builtin::Constructor),
    Group(jillclimb_map_group::Resume),
    SetLike(jillclimb_set_operation::Resume),
    ForEach(CollectionIterator, ObjectId),
    Insert(CollectionId, Value),
}

enum Work {
    Construct(Kind),
    Weak(jillclimb_weak_builtin::Method),
    Group,
    SetLike(jillclimb_set_operation::Method, CollectionId),
    Allocate(Allocation),
    Store(CollectionId, Value),
    Delete(CollectionId),
    Clear(CollectionId),

    Compute(CollectionId, Value, ObjectId),
    Each(CollectionId, ObjectId),
    Return(Value),
    TypeError,
}

enum Allocation {
    Iterator(CollectionIterator, ObjectId),
    Result(ObjectId, CollectionIterator, Option<(Value, Value)>),
}

enum Operation {
    Get,
    Has,
    Delete,
    Clear,
    Size,
    Set,
    Upsert,
    Computed,
    Iterator(Mode),
    ForEach,
    SetLike(jillclimb_set_operation::Method),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    method: CollectionMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    let work = prepare(host, budget, heap, tables, method, call)?;
    budget.check(host)?;
    match work {
        Work::Weak(method) => pin!(method.begin(host, budget, heap, call))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::Weak(r)))),
        Work::Construct(kind) => pin!(jillclimb_collection_constructor::begin(
            host, budget, heap, tables, kind, call
        ))
        .await
        .map(|s| s.map_resume(|r| Resume(Stage::Construct(r)))),
        Work::Group => pin!(jillclimb_map_group::begin(host, budget, heap, call))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::Group(r)))),
        Work::SetLike(op, id) => pin!(op.begin(host, budget, heap, tables, id, call.arg(0)))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::SetLike(r)))),
        Work::Allocate(plan) => pin!(allocate(host, budget, heap, plan))
            .await
            .map(|id| returned(Value::Object(id))),
        Work::Delete(id) => tables
            .delete(host, budget, id, call.arg(0))
            .map(|found| returned(Value::Boolean(found))),
        Work::Clear(id) => tables
            .clear(host, budget, id)
            .map(|()| returned(Value::Undefined)),
        Work::Store(id, value) => pin!(tables.set(host, budget, id, call.arg(0), call.arg(1)))
            .await
            .map(|()| returned(value)),
        Work::Compute(id, key, callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Undefined,
            args: Arguments::One(key),
            resume: Resume(Stage::Insert(id, key)),
        }),
        Work::Each(id, callee) => for_each(
            host,
            budget,
            tables,
            CollectionIterator::new(id, Mode::Entries),
            callee,
            call,
        ),
        Work::Return(value) => Ok(returned(value)),
        Work::TypeError => Ok(TYPE_ERROR),
    }
}

fn prepare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    tables: &Collections<H>,
    method: CollectionMethod,
    call: Call<'_>,
) -> Result<Work, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let builtin = Builtin::Collection(method);
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Ok(Work::TypeError);
    }
    let op = match method {
        CollectionMethod::WeakRef => {
            return Ok(Work::Weak(jillclimb_weak_builtin::Method::Reference));
        }
        CollectionMethod::FinalizationRegistry => {
            return Ok(Work::Weak(jillclimb_weak_builtin::Method::Registry));
        }
        CollectionMethod::WeakRefDeref => {
            return Ok(Work::Weak(jillclimb_weak_builtin::Method::Deref));
        }
        CollectionMethod::RegistryRegister => {
            return Ok(Work::Weak(jillclimb_weak_builtin::Method::Register));
        }
        CollectionMethod::RegistryUnregister => {
            return Ok(Work::Weak(jillclimb_weak_builtin::Method::Unregister));
        }
        CollectionMethod::Map => return Ok(Work::Construct(Kind::Map)),
        CollectionMethod::Set => return Ok(Work::Construct(Kind::Set)),
        CollectionMethod::WeakMap => return Ok(Work::Construct(Kind::WeakMap)),
        CollectionMethod::WeakSet => return Ok(Work::Construct(Kind::WeakSet)),
        CollectionMethod::MapSpecies | CollectionMethod::SetSpecies => {
            return Ok(Work::Return(call.receiver));
        }
        CollectionMethod::MapGroupBy => return Ok(Work::Group),
        CollectionMethod::MapNext => {
            return next(host, budget, heap, tables, Kind::Map, call.receiver);
        }
        CollectionMethod::SetNext => {
            return next(host, budget, heap, tables, Kind::Set, call.receiver);
        }
        CollectionMethod::MapGet | CollectionMethod::WeakMapGet => Operation::Get,
        CollectionMethod::MapHas
        | CollectionMethod::WeakMapHas
        | CollectionMethod::SetHas
        | CollectionMethod::WeakSetHas => Operation::Has,
        CollectionMethod::MapDelete
        | CollectionMethod::WeakMapDelete
        | CollectionMethod::SetDelete
        | CollectionMethod::WeakSetDelete => Operation::Delete,
        CollectionMethod::MapSize | CollectionMethod::SetSize => Operation::Size,
        CollectionMethod::MapClear | CollectionMethod::SetClear => Operation::Clear,
        CollectionMethod::MapSet
        | CollectionMethod::WeakMapSet
        | CollectionMethod::SetAdd
        | CollectionMethod::WeakSetAdd => Operation::Set,
        CollectionMethod::MapGetOrInsert | CollectionMethod::WeakMapGetOrInsert => {
            Operation::Upsert
        }
        CollectionMethod::MapGetOrInsertComputed | CollectionMethod::WeakMapGetOrInsertComputed => {
            Operation::Computed
        }
        CollectionMethod::MapEntries | CollectionMethod::SetEntries => {
            Operation::Iterator(Mode::Entries)
        }
        CollectionMethod::MapValues | CollectionMethod::SetValues => {
            Operation::Iterator(Mode::Values)
        }
        CollectionMethod::MapKeys => Operation::Iterator(Mode::Keys),
        CollectionMethod::MapForEach | CollectionMethod::SetForEach => Operation::ForEach,
        CollectionMethod::SetUnion => Operation::SetLike(jillclimb_set_operation::Method::Union),
        CollectionMethod::SetSymmetricDifference => {
            Operation::SetLike(jillclimb_set_operation::Method::SymmetricDifference)
        }
        CollectionMethod::SetDifference => {
            Operation::SetLike(jillclimb_set_operation::Method::Difference)
        }
        CollectionMethod::SetIntersection => {
            Operation::SetLike(jillclimb_set_operation::Method::Intersection)
        }
        CollectionMethod::SetIsDisjointFrom => {
            Operation::SetLike(jillclimb_set_operation::Method::Disjoint)
        }
        CollectionMethod::SetIsSubsetOf => {
            Operation::SetLike(jillclimb_set_operation::Method::Subset)
        }
        CollectionMethod::SetIsSupersetOf => {
            Operation::SetLike(jillclimb_set_operation::Method::Superset)
        }
    };
    let Value::Object(owner) = call.receiver else {
        return Ok(Work::TypeError);
    };
    let ObjectKind::Collection(id) = heap.kind(owner)? else {
        return Ok(Work::TypeError);
    };
    if tables.owner(id)? != owner {
        return Err(Fault::InvalidState);
    }
    let kind = tables.kind(id)?;
    if jillclimb_collection_constructor::prototype(kind) != builtin.definition().owner {
        return Ok(Work::TypeError);
    }
    let key = call.arg(0);
    let value = call.arg(1);
    if kind.is_weak() && heap.weak_target(key)?.is_none() {
        if matches!(op, Operation::Get) {
            return Ok(Work::Return(Value::Undefined));
        }
        if matches!(op, Operation::Has | Operation::Delete) {
            return Ok(Work::Return(Value::Boolean(false)));
        }
        return Ok(Work::TypeError);
    }
    match op {
        Operation::Get => Ok(Work::Return(
            tables
                .get(host, budget, id, key)?
                .unwrap_or(Value::Undefined),
        )),
        Operation::Has => Ok(Work::Return(Value::Boolean(
            tables.get(host, budget, id, key)?.is_some(),
        ))),
        Operation::Delete => Ok(Work::Delete(id)),
        Operation::Size => Ok(Work::Return(Value::Number(f64::from(tables.size(id)?)))),
        Operation::Clear => Ok(Work::Clear(id)),
        Operation::Set | Operation::Upsert => {
            let upsert = matches!(op, Operation::Upsert);
            if upsert && let Some(old) = tables.get(host, budget, id, key)? {
                return Ok(Work::Return(old));
            }
            heap.check_value(key)?;
            if !kind.is_set() {
                heap.check_value(value)?;
            }
            Ok(Work::Store(id, if upsert { value } else { call.receiver }))
        }
        Operation::Computed => {
            let Some(callee) = callable(heap, value)? else {
                return Ok(Work::TypeError);
            };
            let key = canonical_key(key);
            if let Some(value) = tables.get(host, budget, id, key)? {
                return Ok(Work::Return(value));
            }
            heap.check_value(key)?;
            Ok(Work::Compute(id, key, callee))
        }
        Operation::Iterator(mode) => {
            let proto = if kind.is_set() {
                Intrinsic::SetIteratorPrototype
            } else {
                Intrinsic::MapIteratorPrototype
            };
            let prototype = heap.intrinsic(proto)?;
            let iter = CollectionIterator::new(id, mode);
            Ok(Work::Allocate(Allocation::Iterator(iter, prototype)))
        }
        Operation::ForEach => {
            let Some(callee) = callable(heap, key)? else {
                return Ok(Work::TypeError);
            };
            Ok(Work::Each(id, callee))
        }
        Operation::SetLike(method) => Ok(Work::SetLike(method, id)),
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    match resume.0 {
        Stage::Weak(r) => pin!(r.resume(host, budget, heap, call, result))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::Weak(r)))),
        Stage::Construct(r) => pin!(r.resume(host, budget, heap, tables, call, result))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::Construct(r)))),
        Stage::Group(r) => pin!(r.resume(host, budget, heap, tables, result))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::Group(r)))),
        Stage::SetLike(r) => pin!(r.resume(host, budget, heap, tables, result))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::SetLike(r)))),
        Stage::ForEach(iter, callee) => match result {
            Ok(_) => for_each(host, budget, tables, iter, callee, call),
            Err(e) => Ok(CallStep::Complete(BuiltinStep::Throw(e))),
        },
        Stage::Insert(id, key) => match result {
            Ok(value) => {
                heap.check_value(value)?;
                // The callback may already have inserted this key. Recheck
                // the live table and preserve the new entry's position.
                pin!(tables.set(host, budget, id, key, value)).await?;
                Ok(returned(value))
            }
            Err(e) => Ok(CallStep::Complete(BuiltinStep::Throw(e))),
        },
    }
}

fn for_each<H>(
    host: &H,
    budget: &mut Budget,
    tables: &Collections<H>,
    mut iter: CollectionIterator,
    callee: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: CollectionHost,
{
    let Some((key, value)) = tables.next(host, budget, &mut iter)? else {
        return Ok(returned(Value::Undefined));
    };
    Ok(CallStep::Call {
        callee,
        receiver: call.arg(1),
        args: Arguments::Three([value, key, call.receiver]),
        resume: Resume(Stage::ForEach(iter, callee)),
    })
}

fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    tables: &Collections<H>,
    kind: Kind,
    receiver: Value,
) -> Result<Work, Fault<H::Error>>
where
    H: HeapHost + CollectionHost,
{
    let Value::Object(object) = receiver else {
        return Ok(Work::TypeError);
    };
    let ObjectKind::CollectionIterator(mut cursor) = heap.kind(object)? else {
        return Ok(Work::TypeError);
    };
    if tables.kind(cursor.collection())? != kind {
        return Ok(Work::TypeError);
    }
    let item = tables.next(host, budget, &mut cursor)?;
    Ok(Work::Allocate(Allocation::Result(object, cursor, item)))
}

async fn allocate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    plan: Allocation,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let (slots, units) = match plan {
        Allocation::Iterator(..) => (1, 0),
        Allocation::Result(_, cursor, Some(_)) if cursor.mode() == Mode::Entries => {
            let (slots, units) = jillclimb_array_like::list_capacity(2).ok_or(Fault::Overflow)?;
            (
                slots
                    .checked_add(jillclimb_iterator_result::SLOTS)
                    .ok_or(Fault::Overflow)?,
                units
                    .checked_add(jillclimb_iterator_result::UNITS)
                    .ok_or(Fault::Overflow)?,
            )
        }
        Allocation::Result(..) => (
            jillclimb_iterator_result::SLOTS,
            jillclimb_iterator_result::UNITS,
        ),
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    match plan {
        Allocation::Iterator(iter, prototype) => {
            let mut batch = heap.batch();
            let object = batch.create_object(
                host,
                budget,
                ObjectKind::CollectionIterator(iter),
                Some(prototype),
            )?;
            budget.check(host)?;
            batch.commit();
            Ok(object)
        }
        Allocation::Result(object, cursor, item) => jillclimb_iterator_result::advance(
            host,
            budget,
            heap,
            object,
            ObjectKind::CollectionIterator(cursor),
            item,
            |host, budget, heap, (key, value)| match cursor.mode() {
                Mode::Keys => Ok(key),
                Mode::Values => Ok(value),
                Mode::Entries => {
                    jillclimb_array_like::array_from_list(host, budget, heap, &[key, value])
                        .map(Value::Object)
                }
            },
        ),
    }
}

fn callable<H>(heap: &Heap<H>, value: Value) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Object(id) = value
        && heap.kind(id)?.is_callable()
    {
        Ok(Some(id))
    } else {
        Ok(None)
    }
}

const fn returned(value: Value) -> CallStep<Resume> {
    CallStep::Complete(BuiltinStep::Return(value))
}
