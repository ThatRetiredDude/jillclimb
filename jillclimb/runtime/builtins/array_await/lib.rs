//! Snapshot fields for a suspended Array.fromAsync. Restore uses captured
//! values throughout. Reading properties again would run guest code.
#![no_std]

use jillclimb_array_from::{After, AwaitPoint, Captured, Parked};
use jillclimb_array_from_async::Resume;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic};
use jillclimb_jobs::Callbacks;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_promise_objects::Capability;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, RealmId, Value};
use jillclimb_vm_call::Native;

const ITEM: u8 = 0;
const MAPPED_ITEM: u8 = 1;
const NEXT: u8 = 2;
const MAPPED_NEXT: u8 = 3;
const CLOSE_TYPE: u8 = 4;
const CLOSE_THROW: u8 = 5;
const CLOSE_REFERENCE: u8 = 6;

/// Wire fields needed before reading the argument window. Only admission
/// against that window can produce the native continuation.
pub struct Candidate<'a, H: HeapHost> {
    heap: &'a Heap<H>,
    owner: ObjectId,
    realm: RealmId,
    callee: ObjectId,
    receiver: Value,
    cap: Capability,
    parked: Parked,
}

impl<H: HeapHost> Candidate<'_, H> {
    pub const fn origin(&self) -> ObjectId {
        self.cap.promise
    }

    /// Check the captured links. The frame owner checks argument chronology,
    /// both await handlers, and the unique reservation of the output promise.
    /// The supplied guest check includes the realm's separate `BigInt` store.
    pub fn admit(
        self,
        arguments: &[Value],
        guest: impl FnMut(Value) -> Result<(), Fault<H::Error>>,
    ) -> Result<Native, Fault<H::Error>> {
        check_links(&self, arguments, guest)?;
        Ok(Native::awaiting_array(
            self.realm,
            self.callee,
            self.receiver,
            Resume::restore(self.heap, self.owner, self.cap, self.parked, arguments)?,
        ))
    }
}

/// Relocate the already captured state without another guest call.
pub fn gc_native(
    native: &mut Native,
    realm: RealmId,
    gc: &mut jillclimb_gc::Gc<'_>,
) -> jillclimb_gc::Result {
    let (callee, receiver, next) = native.parked_array().ok_or(Fault::Unsupported)?;
    *native = Native::awaiting_array(
        realm,
        gc.object(callee)?,
        gc.value(receiver)?,
        next.gc_parked(gc)?,
    );
    Ok(())
}

/// The surrounding context tag, await handler and arguments belong to
/// the VM. The builtin has no destination or live register window.
pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    heap: &Heap<H>,
    native: &Native,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: HeapHost,
    W: Writer,
{
    let (callee, receiver, next) = native.parked_array().ok_or(Fault::InvalidState)?;
    let (cap, parked) = next.parked(heap)?;
    out.begin("array_await")?;
    out.named_u32("callee_id", callee.index())?;
    out.named_value("receiver", receiver)?;
    out.named_u32("promise_id", cap.promise.index())?;
    out.named_u32("resolve_id", cap.callbacks.resolve.index())?;
    out.named_u32("reject_id", cap.callbacks.reject.index())?;
    out.named_u32("target_id", parked.target().index())?;
    out.named_size("index", parked.index().get())?;
    let (tag, record) = match parked.point() {
        AwaitPoint::Indexed {
            source,
            length,
            mapped,
        } => {
            out.named_u8("point", if mapped { MAPPED_ITEM } else { ITEM })?;
            out.named_value("source", source.value())?;
            out.named_size("length", length.get())?;
            return out.end();
        }
        AwaitPoint::Iterator(record, after) => {
            let tag = match after {
                After::Next => NEXT,
                After::Mapped => MAPPED_NEXT,
                After::CloseType => CLOSE_TYPE,
                After::CloseReference => CLOSE_REFERENCE,
                After::CloseThrow(_) => CLOSE_THROW,
            };
            (tag, record)
        }
    };
    out.named_u8("point", tag)?;
    out.named_u32("iterator_id", record.iterator.index())?;
    out.named_u32("next_id", record.next.index())?;
    if let AwaitPoint::Iterator(_, After::CloseThrow(reason)) = parked.point() {
        out.named_value("reason", reason)?;
    }
    out.end()
}

/// Decode a candidate in the isolated restore heap.
pub fn read<'a, H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &'a Heap<H>,
    programs: &Programs<H>,
    owner: ObjectId,
    registers: usize,
) -> Result<Candidate<'a, H>, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + ProgramHost,
    R: Reader,
{
    input.begin("array_await")?;
    let callee = ObjectId::new(input.named_u32("callee_id")?);
    let receiver = input.named_value("receiver")?;
    let cap = Capability {
        promise: ObjectId::new(input.named_u32("promise_id")?),
        callbacks: Callbacks {
            resolve: ObjectId::new(input.named_u32("resolve_id")?),
            reject: ObjectId::new(input.named_u32("reject_id")?),
        },
    };
    let target = ObjectId::new(input.named_u32("target_id")?);
    let index = Length::new(input.named_size("index")?).ok_or(SnapshotError::Invalid)?;
    let point = read_point(input)?;
    input.end()?;
    let parked = Parked::new(target, index, point, heap.parked_callbacks(owner)?)
        .ok_or(SnapshotError::Invalid)?;

    // Only a custom constructor can return an arbitrary existing object.
    let realm = heap.realm_of(callee)?;
    let custom = if let Value::Object(id) = receiver {
        id != heap.intrinsic_in(realm, Intrinsic::Array)?
            && jillclimb_constructors::is_constructor_with(
                heap,
                programs,
                heap.constructor_target(id)?,
                || input.check(),
            )?
    } else {
        false
    };
    if !custom {
        if target.index() <= cap.callbacks.reject.index()
            || !matches!(heap.kind(target)?, ObjectKind::Array { .. })
            || heap.realm_of(target)? != realm
        {
            return Err(SnapshotError::Invalid);
        }
        match point {
            AwaitPoint::Indexed { length, .. } => {
                u32::try_from(length.get()).map_err(|_| SnapshotError::Invalid)?;
            }
            AwaitPoint::Iterator(record, _) => {
                // Both handles were captured before creating the intrinsic
                // Array. The iterator's properties may have changed since.
                if record.iterator.index() >= target.index()
                    || record.next.index() >= target.index()
                {
                    return Err(SnapshotError::Invalid);
                }
            }
        }
    }
    jillclimb_parked_owner::native_owner(heap, owner, realm, Some(cap.callbacks), registers)?;
    if callee.index() >= cap.promise.index()
        || cap.callbacks.reject.index() >= owner.index()
        || heap.kind(callee)? != ObjectKind::Builtin(Builtin::Array(ArrayMethod::FromAsync))
        || !matches!(heap.kind(cap.promise)?, ObjectKind::Promise(_))
        || heap.original_pair(cap.callbacks)?.promise() != cap.promise
    {
        return Err(Fault::InvalidState.into());
    }
    Ok(Candidate {
        heap,
        owner,
        realm,
        callee,
        receiver,
        cap,
        parked,
    })
}

fn read_point<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<AwaitPoint, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let tag = input.named_u8("point")?;
    if matches!(tag, ITEM | MAPPED_ITEM) {
        return Ok(AwaitPoint::Indexed {
            source: Receiver::new(input.named_value("source")?).ok_or(SnapshotError::Invalid)?,
            length: Length::new(input.named_size("length")?).ok_or(SnapshotError::Invalid)?,
            mapped: tag == MAPPED_ITEM,
        });
    }
    let record = Captured {
        iterator: ObjectId::new(input.named_u32("iterator_id")?),
        next: ObjectId::new(input.named_u32("next_id")?),
    };
    let after = match tag {
        NEXT => After::Next,
        MAPPED_NEXT => After::Mapped,
        CLOSE_TYPE => After::CloseType,
        CLOSE_REFERENCE => After::CloseReference,
        CLOSE_THROW => After::CloseThrow(input.named_value("reason")?),
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(AwaitPoint::Iterator(record, after))
}

fn check_links<H>(
    candidate: &Candidate<'_, H>,
    arguments: &[Value],
    mut guest: impl FnMut(Value) -> Result<(), Fault<H::Error>>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let Candidate {
        heap,
        owner,
        receiver,
        cap,
        parked,
        ..
    } = *candidate;
    let Callbacks { resolve, reject } = cap.callbacks;
    let mut earlier = |value, cutoff: ObjectId| {
        if !jillclimb_heap::predates(value, cutoff)
            || matches!(value, Value::Object(id) if id == resolve || id == reject)
        {
            return Err(Fault::InvalidState);
        }
        guest(value)
    };
    earlier(receiver, cap.promise)?;
    let items = *arguments.first().ok_or(Fault::InvalidState)?;
    for &value in arguments.iter().take(3) {
        earlier(value, cap.promise)?;
    }
    if matches!(items, Value::Undefined | Value::Null) || parked.target() == cap.promise {
        return Err(Fault::InvalidState);
    }
    earlier(Value::Object(parked.target()), owner)?;
    match parked.point() {
        AwaitPoint::Indexed { source, .. } => {
            earlier(source.value(), owner)?;
            check_source(heap, items, source.value(), reject)?;
        }
        AwaitPoint::Iterator(record, after) => {
            let method = record.next;
            earlier(Value::Object(record.iterator), owner)?;
            earlier(Value::Object(method), owner)?;
            if record.iterator == cap.promise || !heap.kind(method)?.is_callable() {
                return Err(Fault::InvalidState);
            }
            match after {
                After::CloseThrow(reason) => earlier(reason, owner)?,
                After::CloseReference => {
                    if !matches!(
                        heap.kind(parked.target())?,
                        ObjectKind::ModuleNamespace { .. }
                    ) {
                        return Err(Fault::InvalidState);
                    }
                }
                After::CloseType | After::Next | After::Mapped => (),
            }
        }
    }
    Ok(())
}

/// `ToObject` can retain a fresh wrapper after a getter or an intercepted
/// read. Its primitive slot must still identify the original argument.
fn check_source<H>(
    heap: &Heap<H>,
    items: Value,
    source: Value,
    reject: ObjectId,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    if source.same_value(items) {
        return Ok(());
    }
    let Value::Object(id) = source else {
        return Err(Fault::InvalidState);
    };
    if id.index() <= reject.index() {
        return Err(Fault::InvalidState);
    }
    let kind = heap.kind(id)?;
    let matches = match items {
        Value::Boolean(value) => kind == ObjectKind::Boolean(value),
        Value::String(value) => kind == ObjectKind::String(value),
        Value::Symbol(value) => kind == ObjectKind::Symbol(value),
        Value::BigInt(value) => kind == ObjectKind::BigInt(value),
        Value::Number(_) => {
            matches!(kind, ObjectKind::Number(n) if items.same_value(Value::Number(n)))
        }
        Value::Object(_) | Value::Undefined | Value::Null => false,
    };
    if matches {
        Ok(())
    } else {
        Err(Fault::InvalidState)
    }
}
