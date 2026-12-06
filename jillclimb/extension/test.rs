#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::{TryReserveError, VecDeque};
use std::convert::Infallible;
use std::future::{Future, pending};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bigint_store::{BigIntHost, BigInts};
use bootstrap::initialize;
use call::{Call, ErrorKind};
use extension::{
    ExtensionHost, ExtensionId, HostBinding, HostCall, HostResult, OwnValue, bind,
    inspect_ordinary, install, invoke,
};
use heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::Intrinsic;
use policy::{Budget, Capability, Fault, Host, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use snapshot::{Atom, Decoder, Encoder, Reader, Writer};
use value::{BigIntId, ObjectId, PropertyKey, Value};

#[derive(Default)]
struct Services {
    calls: Cell<usize>,
    cancel: Cell<bool>,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancel.get()
    }
}

impl HeapHost for Services {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

impl BigIntHost for Services {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, count: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        Local.bigint_buffer(count).await
    }
}

impl ExtensionHost for Services {
    async fn extension(
        &self,
        id: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        self.calls.set(self.calls.get() + 1);
        match id.index() {
            1 => {
                let Value::String(id) = call.arguments()[0] else {
                    panic!("missing argument")
                };
                assert_eq!(call.string(id).unwrap(), &[0xd800, 42]);
                Ok(Some(HostResult::Return(Value::String(id))))
            }
            2 => Ok(Some(HostResult::Throw(call.receiver()))),
            3 => Ok(Some(HostResult::Return(Value::Object(ObjectId::new(
                u32::MAX,
            ))))),
            4 => Ok(Some(HostResult::Throw(Value::BigInt(BigIntId::new(
                u32::MAX,
            ))))),
            5 => Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err()),
            6 => pending().await,
            _ => Ok(None),
        }
    }
}

#[derive(Default)]
struct Stream(VecDeque<Atom>);

impl Writer for Stream {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Stream {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.pop_front())
    }
}

/// Read-only inspection spends fuel on the original budget. Looking up
/// an absent property cannot allocate or replenish the allowance.
#[test]
fn inspection_quota() {
    let host = Services::default();
    let mut original = Budget::new(&Policy::default());
    let heap = ready(initialize(&host, &mut original)).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let integers = BigInts::new();
    let read = |budget: &mut Budget| {
        inspect_ordinary(
            &host,
            budget,
            &heap,
            &integers,
            global,
            &b"absent".map(u16::from),
        )
    };
    let mut reference = Budget::new(&Policy::permissive());
    assert_eq!(
        read(&mut reference).unwrap().unwrap().value(),
        OwnValue::Absent
    );
    let used = reference.used(Resource::Fuel);
    assert!(used > 0);
    for limit in [0, used - 1, used] {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(limit));
        policy.set(Resource::MemoryBytes, Limit::Finite(0));
        let mut budget = Budget::new(&policy);
        if limit == used {
            assert_eq!(
                read(&mut budget).unwrap().unwrap().value(),
                OwnValue::Absent
            );
        }
        assert!(matches!(
            read(&mut budget),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        assert!(matches!(
            budget.check(&host),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
    }
}

/// Installation creates fresh properties atomically. Only host function
/// objects can acquire a service, and revocation affects all aliases.
#[test]
fn installation_and_binding() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let namespace = ready(install(
        &host,
        &mut budget,
        &mut heap,
        None,
        "services",
        HostBinding::Object,
    ))
    .unwrap();
    let global = ready(install(
        &host,
        &mut budget,
        &mut heap,
        Some(namespace),
        "global",
        HostBinding::Global,
    ))
    .unwrap();
    assert_eq!(global, heap.intrinsic(Intrinsic::Global).unwrap());
    let service = ExtensionId::new(1);
    let f = HostBinding::Function { arity: 2, service };
    let id = ready(install(
        &host,
        &mut budget,
        &mut heap,
        Some(namespace),
        "call",
        f,
    ))
    .unwrap();
    assert!(matches!(
        ready(install(
            &host,
            &mut budget,
            &mut heap,
            Some(namespace),
            "call",
            HostBinding::Global
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        bind(&host, &mut budget, &mut heap, global, Some(service)),
        Err(Fault::InvalidState)
    ));
    for (object, key, writable, expected) in [
        (namespace, "call", true, Value::Object(id)),
        (id, "length", false, Value::Number(2.0)),
        (
            id,
            "name",
            false,
            Value::String(
                heap.find(&host, &mut budget, &[99, 97, 108, 108])
                    .unwrap()
                    .unwrap(),
            ),
        ),
    ] {
        let key: Vec<_> = key.encode_utf16().collect();
        let key = heap.find(&host, &mut budget, &key).unwrap().unwrap();
        let d = heap
            .own(&host, &mut budget, object, PropertyKey::String(key))
            .unwrap()
            .unwrap();
        assert!(d.configurable && !d.enumerable);
        assert!(matches!(d.kind,Kind::Data{value, writable:w} if value==expected && w==writable));
    }
    assert!(heap.kind(id).unwrap().is_callable());
    assert_eq!(
        heap.kind(id).unwrap(),
        ObjectKind::HostFunction(Some(service))
    );
    for next in [None, Some(ExtensionId::new(2))] {
        bind(&host, &mut budget, &mut heap, id, next).unwrap();
        assert_eq!(heap.kind(id).unwrap(), ObjectKind::HostFunction(next));
    }
    assert_eq!(host.calls.get(), 0);
}

/// Only valid guest values can return or throw. Refusal, forged handles and
/// capability denial bypass guest exception handling.
#[test]
fn explicit_completions() {
    let integers = BigInts::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    ready(heap.reserve(&host, &mut budget, 1, 2)).unwrap();
    let text = Value::String(heap.intern(&host, &mut budget, &[0xd800, 42]).unwrap());
    let id = heap.intrinsic(Intrinsic::Global).unwrap();
    let call = Call {
        receiver: Value::Object(id),
        args: &[text],
        new_target: None,
    };
    let construct = Call {
        new_target: Some(id),
        ..call
    };
    assert_eq!(
        ready(invoke(
            &host,
            &mut budget,
            &heap,
            &integers,
            Some(ExtensionId::new(1)),
            construct
        ))
        .unwrap(),
        HostResult::Error(ErrorKind::Type)
    );
    assert!(matches!(
        ready(invoke(&host, &mut budget, &heap, &integers, None, call)),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(host.calls.get(), 0);
    let mut method = |i| {
        ready(invoke(
            &host,
            &mut budget,
            &heap,
            &integers,
            Some(ExtensionId::new(i)),
            call,
        ))
    };
    assert!(matches!(
        method(0),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(method(1).unwrap(), HostResult::Return(text));
    assert_eq!(method(2).unwrap(), HostResult::Throw(Value::Object(id)));
    for i in [3, 4] {
        assert!(matches!(method(i), Err(Fault::InvalidState)));
    }
    assert!(matches!(method(5), Err(Fault::Host(_))));
    assert_eq!(host.calls.get(), 6);
    assert_eq!(budget.used(Resource::HostOperations), 0);
}

/// Host quota denial precedes the service and cancellation of a suspended
/// call releases its reservation even with optional limits disabled.
#[test]
fn suspension_and_quota() {
    let integers = BigInts::new();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let heap = ready(initialize(&host, &mut budget)).unwrap();
        let mut restricted = policy.clone();
        restricted.set(Resource::HostOperations, Limit::Finite(0));
        let mut blocked = Budget::new(&restricted);
        let call = Call {
            receiver: Value::Undefined,
            args: &[],
            new_target: None,
        };
        let service = Some(ExtensionId::new(6));
        assert!(matches!(
            ready(invoke(&host, &mut blocked, &heap, &integers, service, call)),
            Err(Fault::Exhausted(Resource::HostOperations))
        ));
        assert_eq!(host.calls.get(), 0);
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut future = pin!(invoke(&host, &mut budget, &heap, &integers, service, call));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            host.cancel.set(true);
            assert!(matches!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        assert_eq!(host.calls.get(), 1);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

/// Invalid arguments and receivers cannot reach a host callback.
#[test]
fn validate_before_effects() {
    let integers = BigInts::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let heap = ready(initialize(&host, &mut budget)).unwrap();
    let invalid = Value::Object(ObjectId::new(u32::MAX));
    let missing = Value::BigInt(BigIntId::new(1));
    for (receiver, arg) in [
        (Value::Null, invalid),
        (invalid, Value::Null),
        (Value::Null, missing),
        (missing, Value::Null),
    ] {
        let call = Call {
            receiver,
            args: &[arg],
            new_target: None,
        };
        let error = ready(invoke(
            &host,
            &mut budget,
            &heap,
            &integers,
            Some(ExtensionId::new(2)),
            call,
        ))
        .unwrap_err();
        assert!(matches!(error, Fault::InvalidState));
    }
    assert_eq!(host.calls.get(), 0);
}

/// A snapshot preserves aliases but contains no service selector.
/// Each restored identity needs an explicit grant from the new host.
#[test]
fn snapshot_omits_authority() {
    let integers = BigInts::new();
    let old = Services::default();
    let limits = Policy::default();
    let mut budget = Budget::new(&limits);
    let mut heap = ready(initialize(&old, &mut budget)).unwrap();
    let service = ExtensionId::new(0xf751_9ea3);
    let binding = HostBinding::Function { arity: 1, service };
    let id = ready(install(
        &old,
        &mut budget,
        &mut heap,
        None,
        "notify",
        binding,
    ))
    .unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    ready(heap.reserve(&old, &mut budget, 2, 5)).unwrap();
    let key = heap.intern_str(&old, &mut budget, "alias").unwrap();
    let alias = PropertyKey::String(key);
    assert!(
        heap.define(
            &old,
            &mut budget,
            global,
            alias,
            Descriptor::data(Value::Object(id)).into()
        )
        .unwrap()
    );
    let capture = |heap: &Heap<Services>, budget: &Budget| {
        let mut stream = Stream::default();
        let mut out = Encoder::new(&old, &mut stream, budget, 1).unwrap();
        heap.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        (stream, checkpoint)
    };
    let (mut data, checkpoint) = capture(&heap, &budget);
    assert!(!data.0.contains(&Atom::U32(service.index())));
    bind(&old, &mut budget, &mut heap, id, None).unwrap();
    let (revoked, _) = capture(&heap, &budget);
    assert_eq!(data.0, revoked.0);

    let host = Services::default();
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &limits, 1).unwrap();
    let mut restored = ready(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    let Kind::Data {
        value: Value::Object(saved),
        ..
    } = restored
        .own(&host, &mut resumed, global, alias)
        .unwrap()
        .unwrap()
        .kind
    else {
        panic!("lost alias")
    };
    assert_eq!(saved, id);
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[],
    };
    let ObjectKind::HostFunction(unbound) = restored.kind(saved).unwrap() else {
        panic!("lost function")
    };
    assert_eq!(unbound, None);
    assert!(matches!(
        ready(invoke(
            &host,
            &mut resumed,
            &restored,
            &integers,
            unbound,
            call
        )),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(host.calls.get(), 0);
    bind(
        &host,
        &mut resumed,
        &mut restored,
        id,
        Some(ExtensionId::new(2)),
    )
    .unwrap();
    let ObjectKind::HostFunction(grant) = restored.kind(saved).unwrap() else {
        panic!("lost alias")
    };
    assert_eq!(
        ready(invoke(
            &host,
            &mut resumed,
            &restored,
            &integers,
            grant,
            call
        ))
        .unwrap(),
        HostResult::Throw(Value::Null)
    );
    assert_eq!(host.calls.get(), 1);
    assert_eq!(old.calls.get(), 0);
}
