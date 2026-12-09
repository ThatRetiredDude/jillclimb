//! Links between provisional heap objects and their buffer storage.
#![no_std]

use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{Function, Promise};
use jillclimb_policy::Fault;
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::ObjectId;

/// Staging may admit these slots only if validation follows before publication.
pub const fn external(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::ArrayBuffer(_) | ObjectKind::TypedArray { .. } | ObjectKind::DataView { .. }
    )
}

/// Each new buffer and its unique object are committed together. Both stores
/// are append-only, including after detachment. Checking publication order
/// proves the inverse link for every buffer in one pass without scratch space.
/// Return the number of pending timeout jobs stored in the heap.
pub fn validate<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    buffers: &Buffers<H>,
) -> Result<usize, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + BufferHost,
    R: Reader,
{
    let mut owners = 0usize;
    let mut timers = 0usize;
    for slot in 0..heap.slot_count()? {
        input.check()?;
        let kind = heap.object_at(slot)?;
        if let Some(ObjectKind::ArrayBuffer(id)) = kind {
            if owners >= buffers.count() || usize::try_from(id.index()).ok() != Some(owners) {
                return Err(SnapshotError::Invalid);
            }
            owners = owners.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if let Some(ObjectKind::Promise(promise)) = kind
            && let Some(waiter) = promise.waiter()
        {
            // Promise decoding checks alignment and publication order.
            // A wait must link to a live shared word and its own first
            // resolving function, never to an arbitrary callable.
            input.check()?;
            if waiter.buffer.index() >= slot
                || waiter.resolve.index() <= slot
                || waiter.resolve.index() >= heap.slot_count()?
            {
                return Err(SnapshotError::Invalid);
            }
            let Some(ObjectKind::ArrayBuffer(id)) = heap.object_at(waiter.buffer.index())? else {
                return Err(SnapshotError::Invalid);
            };
            let (shape, external) = buffers.snapshot_shape(id)?;
            if external
                || !shape.is_shared()
                || shape.byte_length().saturating_sub(waiter.byte_offset) < 4
            {
                return Err(SnapshotError::Invalid);
            }
            let Some(ObjectKind::PromiseFunction(Function::Resolve(pair))) =
                heap.object_at(waiter.resolve.index())?
            else {
                return Err(SnapshotError::Invalid);
            };
            let promise = ObjectId::new(slot);
            if pair != Promise::new(promise).1 {
                return Err(SnapshotError::Invalid);
            }
            // The shared buffer may come from any realm. The intrinsic
            // resolver is created alongside the promise and enters its realm.
            if heap.has_secondary() {
                input.check()?;
                if heap.realm_of(promise)? != heap.realm_of(waiter.resolve)? {
                    return Err(SnapshotError::Invalid);
                }
            }
            if waiter.deadline.is_some() {
                timers = timers.checked_add(1).ok_or(SnapshotError::Invalid)?;
            }
        }
        let Some(ObjectKind::TypedArray { buffer, .. } | ObjectKind::DataView { buffer, .. }) =
            kind
        else {
            continue;
        };
        if buffer.index() >= slot {
            return Err(SnapshotError::Invalid);
        }
        let Some(ObjectKind::ArrayBuffer(id)) = heap.object_at(buffer.index())? else {
            return Err(SnapshotError::Invalid);
        };
        let (shape, _) = buffers.snapshot_shape(id)?;
        if let Some(ObjectKind::TypedArray { view, .. }) = kind
            && (!view.valid_for(shape)
                || (!view.is_fixed_length(shape) && !heap.extensible(ObjectId::new(slot))?))
        {
            return Err(SnapshotError::Invalid);
        }
        if let Some(ObjectKind::DataView { view, .. }) = kind
            && !view.valid_for(shape)
        {
            return Err(SnapshotError::Invalid);
        }
    }
    if owners != buffers.count() {
        return Err(SnapshotError::Invalid);
    }
    Ok(timers)
}
