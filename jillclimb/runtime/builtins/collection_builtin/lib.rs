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
use jillclimb_weak_cell::Target;

#[derive(Clone, Copy, Debug)]
pub struct Resume(jillclimb_heap::PendingGetter<Stage>);

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        self.0.enter(heap).is_ok_and(|stage| {
            matches!(stage, Stage::Construct(next) if next.preserves_throw())
                || matches!(stage, Stage::Group(next) if next.preserves_throw())
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Construct(jillclimb_collection_constructor::Resume),
    Weak(jillclimb_weak_builtin::Constructor),
    Group(jillclimb_map_group::Resume),
    SetLike(jillclimb_set_operation::Resume),
    ForEach(CollectionIterator, Visitor),
    Insert(CollectionId, ObjectId, MapKey),
}

/// The entries remain live while the callback and its receivers stay fixed.
#[derive(Clone, Copy, Debug)]
struct Visitor {
    callee: ObjectId,
    owner: ObjectId,
    receiver: Value,
}

/// Retain the original map brand through a guest callback. A weak
/// insertion cannot carry a primitive other than a symbol.
#[derive(Clone, Copy, Debug)]
enum MapKey {
    Strong(Value),
    Weak(Target),
}

impl MapKey {
    const fn value(self) -> Value {
        match self {
            Self::Strong(value) => value,
            Self::Weak(target) => target.value(),
        }
    }

    const fn admit<E>(self, kind: Kind) -> Result<Value, Fault<E>> {
        match (self, kind) {
            (Self::Strong(key), Kind::Map) => Ok(key),
            (Self::Weak(target), Kind::WeakMap) => Ok(target.value()),
            _ => Err(Fault::InvalidState),
        }
    }
}

enum Work<'tables> {
    Construct(Kind, ObjectId),
    Weak(jillclimb_weak_builtin::Method),
    Group,
    SetLike(jillclimb_set_operation::Method, CollectionId),
    Iterator(CollectionId, Mode, ObjectId),
    Advance(jillclimb_heap::CollectionStep<'tables>),
    Store(CollectionId, Value),
    Delete(CollectionId),
    Clear(CollectionId),
    Compute(CollectionId, ObjectId, MapKey, ObjectId),
    Each(CollectionId, Visitor),
    Return(Value),
    Reject(Rejection),
}

impl Work<'_> {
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

/// A branded receiver for a single synchronous dispatch. Each subsequent
/// table access must still check the provider's current view.
struct Receiver<'a, B, E> {
    tables: &'a KeyedTables<B, E>,
    id: CollectionId,
    kind: Kind,
    owner: ObjectId,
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
            Self::RequiresNew(Kind::Map) => "construct Map with 'new'",
            Self::RequiresNew(Kind::Set) => "construct Set with 'new'",
            Self::RequiresNew(Kind::WeakMap) => "construct WeakMap with 'new'",
            Self::RequiresNew(Kind::WeakSet) => "construct WeakSet with 'new'",
            Self::ConstructMethod => "collection method is not a constructor",
            Self::Receiver(Kind::Map) => "expected a Map receiver",
            Self::Receiver(Kind::Set) => "expected a Set receiver",
            Self::Receiver(Kind::WeakMap) => "expected a WeakMap receiver",
            Self::Receiver(Kind::WeakSet) => "expected a WeakSet receiver",
            Self::IteratorReceiver => "incompatible collection iterator receiver",
            Self::WeakKey => "weak collections require an object or an unregistered symbol",
            Self::Callback(Callback::MapComputed) => {
                "Map.prototype.getOrInsertComputed: callback must be a function"
            }
            Self::Callback(Callback::WeakMapComputed) => {
                "WeakMap.prototype.getOrInsertComputed: callback must be a function"
            }
            Self::Callback(Callback::MapForEach) => {
                "Map.prototype.forEach: callback must be a function"
            }
            Self::Callback(Callback::SetForEach) => {
                "Set.prototype.forEach: callback must be a function"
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
    heap.check_payer(budget)?;
    heap.check_collections(tables)?;
    let work = prepare(host, budget, heap, tables, method, call)?;
    budget.check(host)?;
    let step = match work {
        Work::Weak(method) => pin!(method.begin(host, budget, heap, call))
            .await
            .map(|s| s.map_resume(Stage::Weak)),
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
        .map(|s| s.map_resume(Stage::Construct)),
        Work::Group => pin!(jillclimb_map_group::begin(host, budget, heap, call))
            .await
            .map(|s| s.map_resume(Stage::Group)),
        Work::SetLike(op, id) => pin!(op.begin(host, budget, heap, tables, id, call.arg(0)))
            .await
            .map(|s| s.map_resume(Stage::SetLike)),
        Work::Iterator(id, mode, prototype) => {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            heap.batch()
                .collections(tables)?
                .iterator(host, budget, id, mode, prototype)
                .map(|id| returned(Value::Object(id)))
        }
        Work::Advance(step) => pin!(advance(host, budget, heap, step))
            .await
            .map(|id| returned(Value::Object(id))),
        Work::Delete(id) => tables
            .delete(host, budget, id, call.arg(0))
            .map(|found| returned(Value::Boolean(found))),
        Work::Clear(id) => tables
            .clear(host, budget, id)
            .map(|()| returned(Value::Undefined)),
        Work::Store(id, value) => pin!(
            heap.collection_insertion(tables, id, call.arg(0), call.arg(1))?
                .put(host, budget)
        )
        .await
        .map(|()| returned(value)),
        Work::Compute(id, owner, key, callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Undefined,
            args: Arguments::One(key.value()),
            resume: Stage::Insert(id, owner, key),
        }),
        Work::Each(id, visitor) => for_each(
            host,
            budget,
            tables,
            tables.iterator(id, Mode::Entries)?.1,
            visitor,
        ),
        Work::Return(value) => Ok(returned(value)),
        Work::Reject(reason) => {
            let error = pin!(reason.diagnostic().create(host, budget, heap)).await?;
            Ok(CallStep::Complete(BuiltinStep::Throw(Value::Object(error))))
        }
    }?;
    suspend(heap, step)
}

fn prepare<'tables, H, B>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    tables: &'tables KeyedTables<B, H::Error>,
    method: CollectionMethod,
    call: Call<'_>,
) -> Result<Work<'tables>, Fault<H::Error>>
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
    let receiver = Receiver {
        tables,
        id,
        kind,
        owner,
    };
    prepare_table(cancel, budget, heap, &receiver, op, call)
}

fn prepare_table<'tables, H, B>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: &Receiver<'tables, B, H::Error>,
    op: Operation,
    call: Call<'_>,
) -> Result<Work<'tables>, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    let Receiver {
        tables,
        id,
        kind,
        owner,
    } = *receiver;
    let key = call.arg(0);
    let value = call.arg(1);
    let weak = if kind.is_weak() {
        heap.weak_target(key)?
    } else {
        None
    };
    if kind.is_weak() && weak.is_none() {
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
                return Ok(Work::Each(
                    id,
                    Visitor {
                        callee,
                        owner,
                        receiver: value,
                    },
                ));
            }
            let key = canonical_key(key);
            if let Some(value) = tables.get(cancel, budget, id, key)? {
                return Ok(Work::Return(value));
            }
            heap.check_value(key)?;
            let key = match weak {
                Some(target) => MapKey::Weak(target),
                None => MapKey::Strong(key),
            };
            Ok(Work::Compute(id, owner, key, callee))
        }
        Operation::Iterator(mode) => {
            let proto = if kind.is_set() {
                Intrinsic::SetIteratorPrototype
            } else {
                Intrinsic::MapIteratorPrototype
            };
            let prototype = heap.intrinsic(proto)?;
            Ok(Work::Iterator(id, mode, prototype))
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
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    heap.check_payer(budget)?;
    heap.check_collections(tables)?;
    let stage = resume.0.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let step = match stage {
        Stage::Weak(r) => pin!(r.resume(host, budget, heap, result))
            .await
            .map(|s| s.map_resume(Stage::Weak)),
        Stage::Construct(r) => pin!(r.resume(host, budget, heap, tables, result))
            .await
            .map(|s| s.map_resume(Stage::Construct)),
        Stage::Group(r) => pin!(r.resume(host, budget, heap, tables, result))
            .await
            .map(|s| s.map_resume(Stage::Group)),
        Stage::SetLike(r) => pin!(r.resume(host, budget, heap, tables, result))
            .await
            .map(|s| s.map_resume(Stage::SetLike)),
        Stage::ForEach(iter, visitor) => match result {
            Ok(_) => for_each(host, budget, tables, iter, visitor),
            Err(e) => Ok(CallStep::Complete(BuiltinStep::Throw(e))),
        },
        Stage::Insert(id, owner, key) => match result {
            Ok(value) => {
                // Numeric handles can be stale after suspension. Check both
                // directions of the receiver link before changing the table.
                if tables.owner(id)? != owner {
                    return Err(Fault::InvalidState);
                }
                let key = key.admit(tables.kind(id)?)?;
                // The callback may already have inserted this key. Recheck
                // the live table and preserve the new entry's position.
                pin!(
                    heap.collection_insertion(tables, id, key, value)?
                        .put(host, budget)
                )
                .await?;
                Ok(returned(value))
            }
            Err(e) => Ok(CallStep::Complete(BuiltinStep::Throw(e))),
        },
    }?;
    suspend(heap, step)
}

fn for_each<B, E>(
    host: &impl Cancellation,
    budget: &mut Budget,
    tables: &KeyedTables<B, E>,
    mut iter: CollectionIterator,
    visitor: Visitor,
) -> Result<CallStep<Stage>, Fault<E>>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    let Some((key, value)) = tables.next(host, budget, &mut iter)? else {
        return Ok(returned(Value::Undefined));
    };
    Ok(CallStep::Call {
        callee: visitor.callee,
        receiver: visitor.receiver,
        args: Arguments::Three([value, key, Value::Object(visitor.owner)]),
        resume: Stage::ForEach(iter, visitor),
    })
}

fn next<'tables, H, B>(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    heap: &Heap<H>,
    tables: &'tables KeyedTables<B, H::Error>,
    kind: Kind,
    receiver: Value,
) -> Result<Work<'tables>, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    let Value::Object(object) = receiver else {
        return Ok(Work::Reject(Rejection::IteratorReceiver));
    };
    let Some(step) = heap.collection_step(cancel, budget, tables, object, kind)? else {
        return Ok(Work::Reject(Rejection::IteratorReceiver));
    };
    Ok(Work::Advance(step))
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    step: jillclimb_heap::CollectionStep<'_>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    let (slots, units) = if step.item().is_some() && step.mode() == Mode::Entries {
        let (slots, units) = jillclimb_array_like::list_capacity(2).ok_or(Fault::Overflow)?;
        (
            slots
                .checked_add(jillclimb_iterator_result::SLOTS)
                .ok_or(Fault::Overflow)?,
            units
                .checked_add(jillclimb_iterator_result::UNITS)
                .ok_or(Fault::Overflow)?,
        )
    } else {
        (
            jillclimb_iterator_result::SLOTS,
            jillclimb_iterator_result::UNITS,
        )
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let mut context = jillclimb_iterator_result::Resumption::new(batch.realm());
    let value = if let Some((key, value)) = step.item() {
        context.enter(&mut batch, step.iterator())?;
        match step.mode() {
            Mode::Keys => key,
            Mode::Values => value,
            Mode::Entries => Value::Object(jillclimb_array_like::array_from_list(
                host,
                budget,
                &mut batch,
                &[key, value],
            )?),
        }
    } else {
        Value::Undefined
    };
    let result = context.create(host, budget, &mut batch, value, step.item().is_none())?;
    batch.commit_collection_step(host, budget, step)?;
    Ok(result)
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

/// The reentrant caller may return with different stores at matching indices.
fn suspend<H>(
    heap: &mut Heap<H>,
    step: CallStep<Stage>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let stage = match step {
        CallStep::Complete(result) => return Ok(CallStep::Complete(result)),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let pending = heap.suspend_getter(stage)?;
    Ok(step.map_resume(|_| Resume(pending)))
}

const fn returned(value: Value) -> CallStep<Stage> {
    CallStep::Complete(BuiltinStep::Return(value))
}
