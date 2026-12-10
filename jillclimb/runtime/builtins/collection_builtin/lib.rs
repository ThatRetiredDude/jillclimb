//! Keyed collection built-ins and explicit guest continuations.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep};
use jillclimb_collection::{
    CollectionAccess, CollectionId, CollectionIterator, CollectionSlot, Collections, KeyedTables,
    Kind, Mode, canonical_key,
};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Builtin, CollectionMethod, Intrinsic};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Resource, Stop};
use jillclimb_value::{ObjectId, Value};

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
    Construct(Kind, ObjectId),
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
    Reject(Rejection),
}

impl Work {
    const fn constructor(kind: Kind, new_target: Option<ObjectId>) -> Self {
        match new_target {
            Some(target) => Self::Construct(kind, target),
            None => Self::Reject(Rejection::RequiresNew(kind)),
        }
    }

    /// Use the same intrinsic mapping as the brand check. The diagnostic
    /// names the required slot regardless of the receiver's actual kind.
    fn wrong_receiver<E>(prototype: Intrinsic) -> Result<Self, Fault<E>> {
        for kind in [Kind::Map, Kind::Set, Kind::WeakMap, Kind::WeakSet] {
            if jillclimb_collection_constructor::prototype(kind) == prototype {
                return Ok(Self::Reject(Rejection::Receiver(kind)));
            }
        }
        Err(Fault::InvalidState)
    }
}

enum Allocation {
    Iterator(CollectionIterator, ObjectId),
    Result(ObjectId, CollectionIterator, Option<(Value, Value)>),
}

/// A branded receiver for a single synchronous dispatch. Each subsequent
/// table access must still check the provider's current view.
struct Receiver<'a, B, E> {
    tables: &'a KeyedTables<B, E>,
    id: CollectionId,
    kind: Kind,
}

enum Operation {
    Get,
    Has,
    Delete,
    Clear,
    Size,
    Set,
    Upsert,
    Callback(Callback),
    Iterator(Mode),
    SetLike(jillclimb_set_operation::Method),
}

enum Callback {
    MapComputed,
    WeakMapComputed,
    MapForEach,
    SetForEach,
}

/// The reason captures only intrinsic names. Diagnosing a rejection must
/// never read properties of the receiver, key, callback or global object.
enum Rejection {
    RequiresNew(Kind),
    ConstructMethod,
    Receiver(Kind),
    IteratorReceiver,
    WeakKey,
    Callback(Callback),
}

impl Rejection {
    const fn diagnostic(self) -> Diagnostic<'static> {
        Diagnostic::Type(match self {
            Self::RequiresNew(Kind::Map) => "cannot call `Map` constructor without new",
            Self::RequiresNew(Kind::Set) => "cannot call `Set` constructor without new",
            Self::RequiresNew(Kind::WeakMap) => "cannot call `WeakMap` constructor without new",
            Self::RequiresNew(Kind::WeakSet) => "cannot call `WeakSet` constructor without new",
            Self::ConstructMethod => "collection method is not a constructor",
            Self::Receiver(Kind::Map) => "object does not contain required internal slot `Map`",
            Self::Receiver(Kind::Set) => "object does not contain required internal slot `Set`",
            Self::Receiver(Kind::WeakMap) => {
                "object does not contain required internal slot `WeakMap`"
            }
            Self::Receiver(Kind::WeakSet) => {
                "object does not contain required internal slot `WeakSet`"
            }
            Self::IteratorReceiver => "incompatible collection iterator receiver",
            Self::WeakKey => "weak collections require an object or an unregistered symbol",
            Self::Callback(Callback::MapComputed) => {
                "method `Map.prototype.getOrInsertComputed` called with non-callable callback function"
            }
            Self::Callback(Callback::WeakMapComputed) => {
                "method `WeakMap.prototype.getOrInsertComputed` called with non-callable callback function"
            }
            Self::Callback(Callback::MapForEach) => {
                "method `Map.prototype.forEach` called with non-callable callback function"
            }
            Self::Callback(Callback::SetForEach) => {
                "method `Set.prototype.forEach` called with non-callable callback function"
            }
        })
    }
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
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    let work = prepare(host, budget, heap, tables, method, call)?;
    budget.check(host)?;
    match work {
        Work::Weak(method) => pin!(method.begin(host, budget, heap, call))
            .await
            .map(|s| s.map_resume(|r| Resume(Stage::Weak(r)))),
        Work::Construct(kind, target) => pin!(jillclimb_collection_constructor::begin(
            host,
            budget,
            heap,
            tables,
            kind,
            target,
            call.arg(0)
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
        Work::Reject(reason) => {
            let error = pin!(reason.diagnostic().create(host, budget, heap)).await?;
            Ok(CallStep::Complete(BuiltinStep::Throw(Value::Object(error))))
        }
    }
}

fn prepare<H, B>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    tables: &KeyedTables<B, H::Error>,
    method: CollectionMethod,
    call: Call<'_>,
) -> Result<Work, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    budget
        .spend(cancel, Resource::Fuel, 1)
        .map_err(Stop::fault)?;
    let builtin = Builtin::Collection(method);
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Ok(Work::Reject(Rejection::ConstructMethod));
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
        CollectionMethod::Map => return Ok(Work::constructor(Kind::Map, call.new_target)),
        CollectionMethod::Set => return Ok(Work::constructor(Kind::Set, call.new_target)),
        CollectionMethod::WeakMap => return Ok(Work::constructor(Kind::WeakMap, call.new_target)),
        CollectionMethod::WeakSet => return Ok(Work::constructor(Kind::WeakSet, call.new_target)),
        CollectionMethod::MapSpecies | CollectionMethod::SetSpecies => {
            return Ok(Work::Return(call.receiver));
        }
        CollectionMethod::MapGroupBy => return Ok(Work::Group),
        CollectionMethod::MapNext => {
            return next(cancel, budget, heap, tables, Kind::Map, call.receiver);
        }
        CollectionMethod::SetNext => {
            return next(cancel, budget, heap, tables, Kind::Set, call.receiver);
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
        CollectionMethod::MapGetOrInsertComputed => Operation::Callback(Callback::MapComputed),
        CollectionMethod::WeakMapGetOrInsertComputed => {
            Operation::Callback(Callback::WeakMapComputed)
        }
        CollectionMethod::MapEntries | CollectionMethod::SetEntries => {
            Operation::Iterator(Mode::Entries)
        }
        CollectionMethod::MapValues | CollectionMethod::SetValues => {
            Operation::Iterator(Mode::Values)
        }
        CollectionMethod::MapKeys => Operation::Iterator(Mode::Keys),
        CollectionMethod::MapForEach => Operation::Callback(Callback::MapForEach),
        CollectionMethod::SetForEach => Operation::Callback(Callback::SetForEach),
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
    let prototype = builtin.definition().owner;
    let Value::Object(owner) = call.receiver else {
        return Work::wrong_receiver(prototype);
    };
    let ObjectKind::Collection(id) = heap.kind(owner)? else {
        return Work::wrong_receiver(prototype);
    };
    if tables.owner(id)? != owner {
        return Err(Fault::InvalidState);
    }
    let kind = tables.kind(id)?;
    if jillclimb_collection_constructor::prototype(kind) != prototype {
        return Work::wrong_receiver(prototype);
    }
    let receiver = Receiver { tables, id, kind };
    prepare_table(cancel, budget, heap, &receiver, op, call)
}

fn prepare_table<H, B>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: &Receiver<'_, B, H::Error>,
    op: Operation,
    call: Call<'_>,
) -> Result<Work, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    let Receiver { tables, id, kind } = *receiver;
    let key = call.arg(0);
    let value = call.arg(1);
    if kind.is_weak() && heap.weak_target(key)?.is_none() {
        if matches!(op, Operation::Get) {
            return Ok(Work::Return(Value::Undefined));
        }
        if matches!(op, Operation::Has | Operation::Delete) {
            return Ok(Work::Return(Value::Boolean(false)));
        }
        return Ok(Work::Reject(Rejection::WeakKey));
    }
    match op {
        Operation::Get | Operation::Has => {
            let found = tables.get(cancel, budget, id, key)?;
            let result = if matches!(op, Operation::Get) {
                found.unwrap_or(Value::Undefined)
            } else {
                Value::Boolean(found.is_some())
            };
            Ok(Work::Return(result))
        }
        Operation::Delete => Ok(Work::Delete(id)),
        Operation::Size => Ok(Work::Return(Value::Number(f64::from(tables.size(id)?)))),
        Operation::Clear => Ok(Work::Clear(id)),
        Operation::Set | Operation::Upsert => {
            let upsert = matches!(op, Operation::Upsert);
            if upsert && let Some(old) = tables.get(cancel, budget, id, key)? {
                return Ok(Work::Return(old));
            }
            heap.check_value(key)?;
            if !kind.is_set() {
                heap.check_value(value)?;
            }
            Ok(Work::Store(id, if upsert { value } else { call.receiver }))
        }
        Operation::Callback(role) => {
            let computed = match role {
                Callback::MapComputed | Callback::WeakMapComputed => true,
                Callback::MapForEach | Callback::SetForEach => false,
            };
            let argument = if computed { value } else { key };
            let Some(callee) = callable(heap, argument)? else {
                return Ok(Work::Reject(Rejection::Callback(role)));
            };
            if !computed {
                return Ok(Work::Each(id, callee));
            }
            let key = canonical_key(key);
            if let Some(value) = tables.get(cancel, budget, id, key)? {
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
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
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

fn for_each<B, E>(
    host: &impl Cancellation,
    budget: &mut Budget,
    tables: &KeyedTables<B, E>,
    mut iter: CollectionIterator,
    callee: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<E>>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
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

fn next<H, B>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    tables: &KeyedTables<B, H::Error>,
    kind: Kind,
    receiver: Value,
) -> Result<Work, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    let Value::Object(object) = receiver else {
        return Ok(Work::Reject(Rejection::IteratorReceiver));
    };
    let ObjectKind::CollectionIterator(mut cursor) = heap.kind(object)? else {
        return Ok(Work::Reject(Rejection::IteratorReceiver));
    };
    if tables.kind(cursor.collection())? != kind {
        return Ok(Work::Reject(Rejection::IteratorReceiver));
    }
    let item = tables.next(cancel, budget, &mut cursor)?;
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
