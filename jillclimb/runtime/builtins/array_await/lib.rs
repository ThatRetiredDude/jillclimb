//! Snapshot fields for a suspended Array.fromAsync. Restore uses captured
//! values throughout. Reading properties again would run guest code.
#![no_std]

use jillclimb_array_from::{AwaitPoint, Parked};
use jillclimb_array_from_async::Resume;
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic};
use jillclimb_iterator_record::{Await, Record};
use jillclimb_jobs::Callbacks;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_promise_objects::Capability;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, Value};
use jillclimb_vm_call::Native;

const ITEM: u8 = 0;
const MAPPED_ITEM: u8 = 1;
const NEXT: u8 = 2;
const MAPPED_NEXT: u8 = 3;
const CLOSE_TYPE: u8 = 4;
const CLOSE_THROW: u8 = 5;
const CLOSE_REFERENCE: u8 = 6;

/// Rebuild only the already captured state, without another guest call.
pub fn gc_native(
    native: &mut Native,
    realm: jillclimb_value::RealmId,
    gc: &mut jillclimb_gc::Gc<'_>,
) -> jillclimb_gc::Result {
    let (callee, receiver, next) = native.parked_array().ok_or(Fault::Unsupported)?;
    let mut cap = next.capability();
    let mut parked = next.parked().ok_or(Fault::InvalidState)?;
    cap.promise = gc.object(cap.promise)?;
    cap.callbacks.gc(gc)?;
    parked.target = gc.object(parked.target)?;
    match &mut parked.point {
        AwaitPoint::Indexed { source, .. } => {
            *source = Receiver::new(gc.value(source.value())?).ok_or(Fault::InvalidState)?;
        }
        AwaitPoint::Mapped(record) | AwaitPoint::Iterator(record, _) => {
            *record = Record::captured(
                gc.object(record.iterator())?,
                Some(gc.object(record.next_method().ok_or(Fault::InvalidState)?)?),
            );
        }
    }
    if let AwaitPoint::Iterator(_, Await::Close(BuiltinStep::Throw(reason))) = &mut parked.point {
        *reason = gc.value(*reason)?;
    }
    *native = Native::awaiting_array(
        realm,
        gc.object(callee)?,
        gc.value(receiver)?,
        Resume::restore(cap, parked).ok_or(Fault::InvalidState)?,
    );
    Ok(())
}

/// The surrounding context tag, await handler and arguments belong to
/// the VM. The builtin has no destination or live register window.
pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    native: &Native,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let (callee, receiver, next) = native.parked_array().ok_or(Fault::InvalidState)?;
    let cap = next.capability();
    let parked = next.parked().ok_or(Fault::InvalidState)?;
    out.begin("array_await")?;
    out.named_u32("callee_id", callee.index())?;
    out.named_value("receiver", receiver)?;
    out.named_u32("promise_id", cap.promise.index())?;
    out.named_u32("resolve_id", cap.callbacks.resolve.index())?;
    out.named_u32("reject_id", cap.callbacks.reject.index())?;
    out.named_u32("target_id", parked.target.index())?;
    out.named_size("index", parked.index.get())?;
    let (tag, record) = match parked.point {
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
        AwaitPoint::Mapped(record) => (MAPPED_NEXT, record),
        AwaitPoint::Iterator(record, Await::Next) => (NEXT, record),
        AwaitPoint::Iterator(record, Await::Close(failure)) => {
            let tag = match failure {
                BuiltinStep::Error(ErrorKind::Type) => CLOSE_TYPE,
                BuiltinStep::Error(ErrorKind::Reference) => CLOSE_REFERENCE,
                BuiltinStep::Throw(_) => CLOSE_THROW,
                BuiltinStep::Error(_) | BuiltinStep::Return(_) => {
                    return Err(Fault::InvalidState.into());
                }
            };
            (tag, record)
        }
    };
    out.named_u8("point", tag)?;
    out.named_u32("iterator_id", record.iterator().index())?;
    out.named_u32(
        "next_id",
        record.next_method().ok_or(Fault::InvalidState)?.index(),
    )?;
    if let AwaitPoint::Iterator(_, Await::Close(BuiltinStep::Throw(reason))) = parked.point {
        out.named_value("reason", reason)?;
    }
    out.end()
}

/// Decode a candidate in the isolated restore heap. The owner must call
/// `check` once the argument window is available, before publishing it.
pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    programs: &Programs<H>,
) -> Result<Native, SnapshotError<H::Error, R::Error>>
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
    let next = Resume::restore(
        cap,
        Parked {
            target,
            index,
            point,
        },
    )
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
            AwaitPoint::Iterator(record, _) | AwaitPoint::Mapped(record) => {
                // Both handles were captured before creating the intrinsic
                // Array. The iterator's properties may have changed since.
                if record.iterator().index() >= target.index()
                    || record.next_method().ok_or(SnapshotError::Invalid)?.index() >= target.index()
                {
                    return Err(SnapshotError::Invalid);
                }
            }
        }
    }
    Ok(Native::awaiting_array(realm, callee, receiver, next))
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
    let record = Record::captured(
        ObjectId::new(input.named_u32("iterator_id")?),
        Some(ObjectId::new(input.named_u32("next_id")?)),
    );
    let after = match tag {
        NEXT => Await::Next,
        MAPPED_NEXT => return Ok(AwaitPoint::Mapped(record)),
        CLOSE_TYPE => Await::Close(BuiltinStep::Error(ErrorKind::Type)),
        CLOSE_THROW => Await::Close(BuiltinStep::Throw(input.named_value("reason")?)),
        CLOSE_REFERENCE => Await::Close(BuiltinStep::Error(ErrorKind::Reference)),
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(AwaitPoint::Iterator(record, after))
}

/// Check the captured links. The frame owner checks argument chronology,
/// both await handlers, and the unique reservation of the output promise.
/// The supplied guest check includes the realm's separate `BigInt` store.
pub fn check<H>(
    heap: &Heap<H>,
    owner: ObjectId,
    native: &Native,
    arguments: &[Value],
    mut guest: impl FnMut(Value) -> Result<(), Fault<H::Error>>,
) -> Result<Callbacks, Fault<H::Error>>
where
    H: HeapHost,
{
    let (callee, receiver, next) = native.parked_array().ok_or(Fault::InvalidState)?;
    let cap = next.capability();
    let parked = next.parked().ok_or(Fault::InvalidState)?;
    let Callbacks { resolve, reject } = cap.callbacks;
    if callee.index() >= cap.promise.index()
        || reject.index() >= owner.index()
        || heap.kind(callee)? != ObjectKind::Builtin(Builtin::Array(ArrayMethod::FromAsync))
        || !matches!(heap.kind(cap.promise)?, ObjectKind::Promise(_))
        || heap.original_pair(cap.callbacks)?.promise() != cap.promise
    {
        return Err(Fault::InvalidState);
    }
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
    if matches!(items, Value::Undefined | Value::Null) || parked.target == cap.promise {
        return Err(Fault::InvalidState);
    }
    earlier(Value::Object(parked.target), owner)?;
    let mapping = matches!(
        parked.point,
        AwaitPoint::Mapped(_) | AwaitPoint::Indexed { mapped: true, .. }
    );
    let mapper = arguments.get(1).copied().unwrap_or_default();
    if let Value::Object(id) = mapper {
        if !heap.kind(id)?.is_callable() {
            return Err(Fault::InvalidState);
        }
    } else if mapping || !matches!(mapper, Value::Undefined) {
        return Err(Fault::InvalidState);
    }
    match parked.point {
        AwaitPoint::Indexed { source, .. } => {
            earlier(source.value(), owner)?;
            check_source(heap, items, source.value(), reject)?;
        }
        AwaitPoint::Iterator(record, _) | AwaitPoint::Mapped(record) => {
            let method = record.next_method().ok_or(Fault::InvalidState)?;
            earlier(Value::Object(record.iterator()), owner)?;
            earlier(Value::Object(method), owner)?;
            if record.iterator() == cap.promise || !heap.kind(method)?.is_callable() {
                return Err(Fault::InvalidState);
            }
            if let AwaitPoint::Iterator(_, Await::Close(failure)) = parked.point {
                match failure {
                    BuiltinStep::Throw(reason) => earlier(reason, owner)?,
                    BuiltinStep::Error(ErrorKind::Type) => {}
                    BuiltinStep::Error(ErrorKind::Reference)
                        if matches!(
                            heap.kind(parked.target)?,
                            ObjectKind::ModuleNamespace { .. }
                        ) => {}
                    BuiltinStep::Error(_) | BuiltinStep::Return(_) => {
                        return Err(Fault::InvalidState);
                    }
                }
            }
        }
    }
    Ok(cap.callbacks)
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
