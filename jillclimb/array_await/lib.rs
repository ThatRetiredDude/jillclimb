//! Snapshot fields for a suspended Array.fromAsync. Restore uses captured
//! values throughout. Reading properties again would run guest code.
#![no_std]
#![forbid(unsafe_code)]

use array_from::{AwaitPoint, Parked};
use array_from_async::Resume;
use call::{BuiltinStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, Builtin, Intrinsic};
use iterator_record::{Await, Record};
use jobs::{Callbacks, Function, Promise};
use length::Length;
use object_receiver::Receiver;
use policy::{Fault, Host};
use programs::{ProgramHost, Programs};
use promise_objects::Capability;
use snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use value::{ObjectId, Value};
use vm_call::Native;

const ITEM: u8 = 0;
const MAPPED_ITEM: u8 = 1;
const NEXT: u8 = 2;
const MAPPED_NEXT: u8 = 3;
const CLOSE_TYPE: u8 = 4;
const CLOSE_THROW: u8 = 5;
const CLOSE_REFERENCE: u8 = 6;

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
    out.u32(callee.index())?;
    out.value(receiver)?;
    out.u32(cap.promise.index())?;
    out.u32(cap.callbacks.resolve.index())?;
    out.u32(cap.callbacks.reject.index())?;
    out.u32(parked.target.index())?;
    out.size(parked.index.get())?;
    let (tag, record) = match parked.point {
        AwaitPoint::Indexed {
            source,
            length,
            mapped,
        } => {
            out.u8(if mapped { MAPPED_ITEM } else { ITEM })?;
            out.value(source.value())?;
            return out.size(length.get());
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
    out.u8(tag)?;
    out.u32(record.iterator().index())?;
    out.u32(record.next_method().ok_or(Fault::InvalidState)?.index())?;
    if let AwaitPoint::Iterator(_, Await::Close(BuiltinStep::Throw(reason))) = parked.point {
        out.value(reason)?;
    }
    Ok(())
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
    let callee = ObjectId::new(input.u32()?);
    let receiver = input.value()?;
    let cap = Capability {
        promise: ObjectId::new(input.u32()?),
        callbacks: Callbacks {
            resolve: ObjectId::new(input.u32()?),
            reject: ObjectId::new(input.u32()?),
        },
    };
    let target = ObjectId::new(input.u32()?);
    let index = Length::new(input.size()?).ok_or(SnapshotError::Invalid)?;
    let point = read_point(input)?;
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
    // Bound chains cost one snapshot work unit per hop, just as in the VM.
    let realm = heap.realm_of(callee)?;
    let custom = if let Value::Object(id) = receiver {
        id != heap.intrinsic_in(realm, Intrinsic::Array)?
            && vm_forward::is_constructor_with(heap, programs, id, || input.work(1))?
    } else {
        false
    };
    if !custom {
        if target.index() <= cap.callbacks.reject.index()
            || !matches!(heap.kind(target)?, ObjectKind::Array { .. })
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
    let tag = input.u8()?;
    if matches!(tag, ITEM | MAPPED_ITEM) {
        return Ok(AwaitPoint::Indexed {
            source: Receiver::new(input.value()?).ok_or(SnapshotError::Invalid)?,
            length: Length::new(input.size()?).ok_or(SnapshotError::Invalid)?,
            mapped: tag == MAPPED_ITEM,
        });
    }
    let record = Record::captured(
        ObjectId::new(input.u32()?),
        Some(ObjectId::new(input.u32()?)),
    );
    let after = match tag {
        NEXT => Await::Next,
        MAPPED_NEXT => return Ok(AwaitPoint::Mapped(record)),
        CLOSE_TYPE => Await::Close(BuiltinStep::Error(ErrorKind::Type)),
        CLOSE_THROW => Await::Close(BuiltinStep::Throw(input.value()?)),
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
    let (_, pair) = Promise::new(cap.promise);
    if callee.index() >= cap.promise.index()
        || cap.promise.index() >= resolve.index()
        || resolve.index() >= reject.index()
        || reject.index() >= owner.index()
        || heap.kind(callee)? != ObjectKind::Builtin(Builtin::Array(ArrayMethod::FromAsync))
        || !matches!(heap.kind(cap.promise)?, ObjectKind::Promise(_))
        || heap.kind(resolve)? != ObjectKind::PromiseFunction(Function::Resolve(pair))
        || heap.kind(reject)? != ObjectKind::PromiseFunction(Function::Reject(pair))
    {
        return Err(Fault::InvalidState);
    }
    let mut earlier = |value, cutoff: ObjectId| {
        let valid = match value {
            Value::Object(id) => id.index() < cutoff.index() && id != resolve && id != reject,
            Value::String(id) => id.index() < cutoff.index() || string_unit::get(id).is_some(),
            Value::Symbol(id) => id.index() < cutoff.index(),
            Value::Undefined
            | Value::Null
            | Value::Number(_)
            | Value::Boolean(_)
            | Value::BigInt(_) => true,
        };
        if !valid {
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
