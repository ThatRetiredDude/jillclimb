//! ECMA-262 `ArrayCreate` and resumable `ArraySpeciesCreate`.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{array_with_prototype, list_capacity};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind, Source};
use jillclimb_function_realm::RealmCheck;
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic, WellKnownSymbol};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// No borrow of the original array or its descriptors survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Constructor(Length),
    Species(Length),
    Constructed,
}

/// Create an intrinsic Array with a specified length and optional prototype.
pub async fn array_create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    length: usize,
    prototype: Option<ObjectId>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Ok(length) = u32::try_from(length) else {
        return Ok(BuiltinStep::Error(ErrorKind::Range));
    };
    let prototype = if let Some(prototype) = prototype {
        prototype
    } else {
        heap.intrinsic(Intrinsic::ArrayPrototype)?
    };
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let mut batch = heap.batch();
    let array = create_in(host, budget, &mut batch, length, prototype)?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(array)))
}

/// Publish a primitive receiver and its intrinsic result together.
pub async fn boxed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    length: u32,
) -> Result<(ObjectId, ObjectId), Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 2, 0)).await?;
    let mut batch = heap.batch();
    let pair = boxed_in(host, budget, &mut batch, value, length)?;
    budget.check(host)?;
    batch.commit();
    Ok(pair)
}

/// A primitive receiver cannot select a species. Stage its wrapper and
/// intrinsic result in two slots of the caller's unpublished batch.
pub fn boxed_in<H>(
    host: &H,
    budget: &mut Budget,
    batch: &mut Batch<'_, H>,
    value: Value,
    length: u32,
) -> Result<(ObjectId, ObjectId), Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Object(_)) {
        return Err(Fault::InvalidState);
    }
    let source = jillclimb_to_object::to_object_in(host, budget, batch, value)?
        .ok_or(Fault::InvalidState)?;
    let prototype = batch.intrinsic(Intrinsic::ArrayPrototype)?;
    let result = create_in(host, budget, batch, length, prototype)?;
    Ok((source, result))
}

fn create_in<H>(
    host: &H,
    budget: &mut Budget,
    batch: &mut Batch<'_, H>,
    length: u32,
    prototype: ObjectId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    batch.create_object(
        host,
        budget,
        ObjectKind::Array {
            length,
            writable: true,
        },
        Some(prototype),
    )
}

/// Create a dense Array in a single transaction. Its initial elements
/// are own data properties even if the prototype has indexed setters.
pub async fn array_from_values<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    items: &[Value],
    prototype: ObjectId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Some((slots, units)) = list_capacity(items.len()) else {
        return Ok(BuiltinStep::Error(ErrorKind::Range));
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let id = array_with_prototype(host, budget, &mut batch, items, prototype)?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(id)))
}

/// Non-arrays never consult their constructor. An array may request a
/// custom constructor, which can accept even a length above the Array bound.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    original: ObjectId,
    length: usize,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let length = Length::new(length).ok_or(Fault::Overflow)?;
    let Some(is_array) =
        jillclimb_array_like::is_array(host, budget, heap, Value::Object(original))?
    else {
        return Ok(TYPE_ERROR);
    };
    if !is_array {
        return Ok(CallStep::Complete(
            pin!(array_create(host, budget, heap, length.get(), None)).await?,
        ));
    }
    let name = b"constructor".map(u16::from);
    let step = pin!(jillclimb_proxy_trap::read_named(
        host, budget, heap, original, &name
    ))
    .await?;
    let CallStep::Complete(BuiltinStep::Return(constructor)) = step else {
        return step
            .try_map_resume(|()| heap.suspend_getter(Phase::Constructor(length)).map(Resume));
    };
    pin!(species(host, budget, heap, length, constructor)).await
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
    let phase = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    match phase {
        Phase::Constructor(length) => pin!(species(host, budget, heap, length, value)).await,
        Phase::Species(length) => pin!(construct(host, budget, heap, length, value)).await,
        Phase::Constructed => {
            if !matches!(value, Value::Object(_)) {
                return Err(Fault::InvalidState);
            }
            heap.check_value(value)?;
            Ok(CallStep::Complete(BuiltinStep::Return(value)))
        }
    }
}

async fn species<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    length: Length,
    constructor: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let species = if let Value::Object(id) = constructor {
        let Some(realm) =
            jillclimb_function_realm::get(host, budget, heap, id, RealmCheck::IfConstructor)?
        else {
            return Ok(TYPE_ERROR);
        };
        if realm != heap.realm() && id == heap.intrinsic_in(realm, Intrinsic::Array)? {
            return Ok(CallStep::Complete(
                pin!(array_create(host, budget, heap, length.get(), None)).await?,
            ));
        }
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species)?);
        let step = jillclimb_proxy_trap::read_key(host, budget, heap, id, key, constructor)?;
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            value
        } else if let CallStep::Call { callee, .. } = step
            && matches!(
                heap.kind(callee)?,
                ObjectKind::Builtin(Builtin::Array(ArrayMethod::Species))
            )
        {
            constructor
        } else {
            return step
                .try_map_resume(|()| heap.suspend_getter(Phase::Species(length)).map(Resume));
        }
    } else if matches!(constructor, Value::Undefined) {
        Value::Undefined
    } else {
        // A null constructor throws. A null species selects the default.
        return Ok(TYPE_ERROR);
    };
    pin!(construct(host, budget, heap, length, species)).await
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    length: Length,
    species: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Object(callee) = species {
        let kind = heap.kind(callee)?;
        if !kind.is_callable() || matches!(kind, ObjectKind::Builtin(f) if !f.is_constructor()) {
            return Ok(TYPE_ERROR);
        }
        if callee != heap.intrinsic(Intrinsic::Array)? {
            // The VM checks [[Construct]] on guest functions and supplies the
            // final object, including for constructors that return a primitive.
            return Ok(CallStep::Forward {
                callee,
                receiver: Value::Undefined,
                new_target: Some(callee),
                args: Source::Values(Arguments::One(Value::Number(length.number()))),
                resume: Resume(heap.suspend_getter(Phase::Constructed)?),
            });
        }
    } else if !matches!(species, Value::Null | Value::Undefined) {
        return Ok(TYPE_ERROR);
    }
    Ok(CallStep::Complete(
        pin!(array_create(host, budget, heap, length.get(), None)).await?,
    ))
}
