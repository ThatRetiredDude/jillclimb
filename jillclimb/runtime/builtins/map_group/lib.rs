//! ECMA-262 Map.groupBy. Use the intrinsic Map and Array prototypes
//! without exposing intermediate groups or invoking user-defined adders.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_collection::{CollectionAccess, CollectionId, Collections, Kind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_iterable_entries::{Entry, Mode, Progress};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::Value;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    map: Option<CollectionId>,
    items: jillclimb_iterable_entries::Resume,
}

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
        let progress = self.items.resume(host, budget, heap, result)?;
        if let Progress::Step(step) = progress {
            return Ok(step.map_resume(|items| Self { items, ..self }));
        }
        if let Progress::Done = progress {
            let target = if let Some(id) = self.map {
                tables.owner(id)?
            } else {
                let proto = heap.intrinsic(Intrinsic::MapPrototype)?;
                pin!(jillclimb_collection_constructor::create(
                    host,
                    budget,
                    heap,
                    tables,
                    Kind::Map,
                    proto
                ))
                .await?
            };
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                target,
            ))));
        }
        let Progress::Item(cursor, Entry::Pair(key, item)) = progress else {
            return Err(Fault::InvalidState);
        };
        // Prepare the next request before publication. It cannot execute
        // guest code until the VM receives the completed step.
        let step = cursor.advance(host, budget, heap)?;
        let id = pin!(store(host, budget, heap, tables, self.map, key, item)).await?;
        Ok(step.map_resume(|items| Self {
            map: Some(id),
            items,
        }))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(mode) = Mode::group_by(heap, call.arg(0), call.arg(1))? else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    let step = pin!(mode.open(host, budget, heap, call.arg(0))).await?;
    Ok(step.map_resume(|items| Resume { map: None, items }))
}

async fn store<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tables: &mut Collections<H>,
    map: Option<CollectionId>,
    key: Value,
    item: Value,
) -> Result<CollectionId, Fault<H::Error>>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    heap.check_value(key)?;
    if let Some(id) = map
        && let Some(group) = tables.get(host, budget, id, key)?
    {
        pin!(jillclimb_iterable_entries::append(
            host, budget, heap, group, item
        ))
        .await?;
        return Ok(id);
    }
    heap.check_value(item)?;
    let (slots, units) = jillclimb_array_like::list_capacity(1).ok_or(Fault::Overflow)?;
    let (slots, entries) = if map.is_some() {
        (slots, 1)
    } else {
        (slots.checked_add(1).ok_or(Fault::Overflow)?, 2)
    };
    pin!(
        tables.reserve_with_object(host, budget, entries, async |meter| {
            pin!(heap.reserve(host, meter, slots, units)).await
        })
    )
    .await?;
    let mut batch = heap.batch();
    let group = Value::Object(jillclimb_array_like::array_from_list(
        host,
        budget,
        &mut batch,
        &[item],
    )?);
    let id = if let Some(id) = map {
        tables.set_reserved(host, budget, id, key, group)?;
        id
    } else {
        let proto = batch.intrinsic(Intrinsic::MapPrototype)?;
        tables.map_entry(host, budget, key, group, |id, meter| {
            batch.create_object(host, meter, ObjectKind::Collection(id), Some(proto))
        })?
    };
    batch.commit();
    Ok(id)
}
