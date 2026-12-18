#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{TryReserveError, VecDeque};
use std::convert::Infallible;
use std::future::{Future, pending};
use std::num::NonZeroU32;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bootstrap::{additional_capacity, initialize, populate};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_extension::{
    ExtensionHost, ExtensionId, HostBinding, HostCall, HostResult, HostStores, OwnValue,
    RealmSetup, Target, bind, inspect_ordinary, install, invoke,
};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Capability, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Atom, Decoder, Encoder, Reader, Writer};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

#[derive(Default)]
struct Services {
    calls: AtomicUsize,
    cancel: AtomicBool,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

impl CollectionAccess for Services {
    type CollectionError = TryReserveError;
    type Tables = Local;

    fn collection_provider(&self) -> &Local {
        &Local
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

impl BufferHost for Services {
    type BufferBytes = <Local as BufferHost>::BufferBytes;
    type BufferSlots = <Local as BufferHost>::BufferSlots;

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Self::Error> {
        Local.buffer_slots(count).await
    }

    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Self::Error> {
        Local.buffer_bytes(count).await
    }
}

impl ExtensionHost for Services {
    async fn extension(
        &self,
        id: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        self.calls.fetch_add(1, Relaxed);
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
    assert_eq!(host.calls.load(Relaxed), 0);
}

fn stores<'a>(
    integers: &'a mut BigInts<Services>,
    buffers: &'a mut Buffers<Services>,
    collections: &'a mut Collections<Services>,
) -> HostStores<'a, Services> {
    HostStores {
        integers,
        buffers,
        collections,
        roots: None,
    }
}

/// Only valid guest values can return or throw. Refusal, forged handles and
/// capability denial bypass guest exception handling.
#[test]
fn explicit_completions() {
    let mut collections = Collections::<Services>::new();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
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
    let binding = HostBinding::Function {
        arity: 1,
        service: ExtensionId::new(1),
    };
    let callee = ready(install(
        &host,
        &mut budget,
        &mut heap,
        None,
        "demo",
        binding,
    ))
    .unwrap();
    let construct = Call {
        new_target: Some(id),
        ..call
    };
    assert_eq!(
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            construct
        ))
        .unwrap(),
        HostResult::Error(ErrorKind::Type)
    );
    bind(&host, &mut budget, &mut heap, callee, None).unwrap();
    assert!(matches!(
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            call
        )),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(host.calls.load(Relaxed), 0);
    let mut method = |i| {
        bind(
            &host,
            &mut budget,
            &mut heap,
            callee,
            Some(ExtensionId::new(i)),
        )
        .unwrap();
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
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
    assert_eq!(host.calls.load(Relaxed), 6);
}

/// Cancellation stops a pending extension call under both policies.
#[test]
fn suspended_call() {
    let mut collections = Collections::<Services>::new();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let call = Call {
            receiver: Value::Undefined,
            args: &[],
            new_target: None,
        };
        let binding = HostBinding::Function {
            arity: 0,
            service: ExtensionId::new(6),
        };
        let callee = ready(install(
            &host,
            &mut budget,
            &mut heap,
            None,
            "demo",
            binding,
        ))
        .unwrap();
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut future = pin!(invoke(
                &host,
                &mut budget,
                &mut heap,
                stores(&mut integers, &mut buffers, &mut collections),
                Target::Start(callee),
                call
            ));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            host.cancel.store(true, Relaxed);
            assert!(matches!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        assert_eq!(host.calls.load(Relaxed), 1);
    }
}

/// Invalid arguments and receivers cannot reach a host callback.
#[test]
fn validate_before_effects() {
    let mut collections = Collections::<Services>::new();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let binding = HostBinding::Function {
        arity: 1,
        service: ExtensionId::new(2),
    };
    let callee = ready(install(
        &host,
        &mut budget,
        &mut heap,
        None,
        "demo",
        binding,
    ))
    .unwrap();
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
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            call,
        ))
        .unwrap_err();
        assert!(matches!(error, Fault::InvalidState));
    }
    assert_eq!(host.calls.load(Relaxed), 0);
}

/// A snapshot preserves aliases but contains no service selector.
/// Each restored identity needs an explicit grant from the new host.
#[test]
fn snapshot_omits_authority() {
    let mut collections = Collections::<Services>::new();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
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
        let mut out = Encoder::realm(&old, &mut stream, budget, 0).unwrap();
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
    let (mut input, mut resumed) = Decoder::realm(&host, &mut data, &checkpoint, &limits).unwrap();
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
            &mut restored,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(saved),
            call
        )),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(host.calls.load(Relaxed), 0);
    bind(
        &host,
        &mut resumed,
        &mut restored,
        id,
        Some(ExtensionId::new(2)),
    )
    .unwrap();
    assert_eq!(
        restored.kind(saved).unwrap(),
        ObjectKind::HostFunction(Some(ExtensionId::new(2)))
    );
    assert_eq!(
        ready(invoke(
            &host,
            &mut resumed,
            &mut restored,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(saved),
            call
        ))
        .unwrap(),
        HostResult::Throw(Value::Null)
    );
    assert_eq!(host.calls.load(Relaxed), 1);
    assert_eq!(old.calls.load(Relaxed), 0);
}

fn install_child(
    host: &Services,
    budget: &mut Budget,
    heap: &mut Heap<Services>,
    setup: &RealmSetup,
) -> Result<ObjectId, Fault<TryReserveError>> {
    let previous = heap.realm();
    let (slots, units) = additional_capacity().unwrap();
    let (extra_slots, extra_units) = setup.capacity(host, budget)?;
    ready(heap.reserve(host, budget, slots + extra_slots, units + extra_units))?;
    let mut batch = heap.batch();
    populate(host, budget, &mut batch, NonZeroU32::MIN)?;
    let result = setup.install(host, budget, &mut batch)?;
    batch.enter_realm(previous)?;
    budget.check(host)?;
    batch.commit();
    Ok(result)
}

fn grant(
    host: &Services,
    budget: &mut Budget,
    heap: &Heap<Services>,
    target: ObjectId,
    name: &str,
) -> ObjectId {
    let units: Vec<_> = name.encode_utf16().collect();
    let Some(Descriptor {
        enumerable: false,
        configurable: true,
        kind:
            Kind::Data {
                writable: true,
                value: Value::Object(value),
            },
    }) = heap.own_units(host, budget, target, &units).unwrap()
    else {
        panic!("missing binding {name}");
    };
    value
}

/// Child methods and aliases use the new realm's intrinsics. The
/// parent's grants remain absent and child grants can be revoked by ID.
#[test]
fn explicit_child_bindings() {
    const SERVICE: ExtensionId = ExtensionId::new(1);
    const BINDINGS: &[(&str, HostBinding)] = &[
        ("here", HostBinding::Global),
        (
            "send",
            HostBinding::Function {
                arity: 1,
                service: SERVICE,
            },
        ),
        (
            "keyed",
            HostBinding::KeyedFunction {
                service: SERVICE,
                arity: 0,
                key: jillclimb_extension::HostFunctionKey(1),
            },
        ),
        ("legacy", HostBinding::HtmlDda { service: SERVICE }),
        ("\u{1f310}", HostBinding::Object),
        ("source", HostBinding::AbstractModuleSource),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        for group in [Some("tools"), None] {
            let host = Services::default();
            let mut budget = Budget::new(&policy);
            let mut heap = ready(initialize(&host, &mut budget)).unwrap();
            let parent = heap.realm();
            let global = heap.intrinsic(Intrinsic::Global).unwrap();
            let source = heap.intrinsic(Intrinsic::AbstractModuleSource).unwrap();
            ready(install(
                &host,
                &mut budget,
                &mut heap,
                None,
                "only",
                BINDINGS[1].1,
            ))
            .unwrap();
            let setup = RealmSetup::new(group, BINDINGS);
            let target = install_child(&host, &mut budget, &mut heap, &setup).unwrap();
            let child = heap.realm_of(target).unwrap();
            assert_ne!(child, parent);
            assert_eq!(heap.realm(), parent);
            assert!(matches!(
                ready(install(
                    &host,
                    &mut budget,
                    &mut heap,
                    Some(target),
                    "denied",
                    HostBinding::Object
                )),
                Err(Fault::InvalidState)
            ));
            heap.enter_realm(child).unwrap();
            let child_global = heap.intrinsic(Intrinsic::Global).unwrap();
            assert_ne!(child_global, global);
            if let Some(name) = group {
                assert_eq!(grant(&host, &mut budget, &heap, child_global, name), target);
            } else {
                assert_eq!(target, child_global);
            }
            assert!(
                heap.own_units(&host, &mut budget, child_global, &b"only".map(u16::from))
                    .unwrap()
                    .is_none()
            );
            for &(name, binding) in BINDINGS {
                let id = grant(&host, &mut budget, &heap, target, name);
                assert_eq!(heap.realm_of(id).unwrap(), child);
                let expected = match binding {
                    HostBinding::Function { service, .. } => {
                        ObjectKind::HostFunction(Some(service))
                    }
                    HostBinding::KeyedFunction { service, key, .. } => {
                        ObjectKind::KeyedHostFunction {
                            key,
                            service: Some(service),
                        }
                    }
                    HostBinding::HtmlDda { service } => ObjectKind::HtmlDda(Some(service)),
                    HostBinding::Object => ObjectKind::Ordinary,
                    HostBinding::Global => {
                        assert_eq!(id, child_global);
                        continue;
                    }
                    HostBinding::AbstractModuleSource => {
                        assert_ne!(id, source);
                        assert_eq!(id, heap.intrinsic(Intrinsic::AbstractModuleSource).unwrap());
                        continue;
                    }
                };
                let proto = if matches!(
                    binding,
                    HostBinding::Function { .. } | HostBinding::KeyedFunction { .. }
                ) {
                    Intrinsic::FunctionPrototype
                } else {
                    Intrinsic::ObjectPrototype
                };
                assert_eq!(heap.kind(id).unwrap(), expected);
                assert_eq!(
                    heap.prototype(id).unwrap(),
                    Some(heap.intrinsic(proto).unwrap())
                );
            }
            let callback = grant(&host, &mut budget, &heap, target, "send");
            heap.enter_realm(parent).unwrap();
            bind(&host, &mut budget, &mut heap, callback, None).unwrap();
            assert_eq!(heap.kind(callback).unwrap(), ObjectKind::HostFunction(None));
        }
    }
}

/// A failed grant drops the entire staged realm and resets the active
/// intrinsic table. A fresh attempt can reuse the reserved storage.
#[test]
fn child_binding_rollback() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let parent = heap.realm();
    let before = heap.slot_count().unwrap();
    let duplicate = RealmSetup::new(
        Some("group"),
        &[("name", HostBinding::Global), ("name", HostBinding::Object)],
    );
    let reserved = RealmSetup::new(
        None,
        &[
            ("first", HostBinding::Object),
            ("Object", HostBinding::Global),
        ],
    );
    for setup in [
        duplicate,
        reserved,
        RealmSetup::new(Some("group"), &[]).with_globals(&[("group", HostBinding::Object)]),
        RealmSetup::new(None, &[("key", HostBinding::Object)])
            .with_globals(&[("key", HostBinding::Global)]),
        RealmSetup::new(Some("group"), &[("child", HostBinding::Object)])
            .with_children(&[("child", &[])]),
        RealmSetup::new(None, &[]).with_children(&[("child", &[]), ("child", &[])]),
        RealmSetup::new(Some("group"), &[]).with_children(&[(
            "child",
            &[("key", HostBinding::Global), ("key", HostBinding::Object)],
        )]),
    ] {
        assert!(matches!(
            install_child(&host, &mut budget, &mut heap, &setup),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), before);
        assert_eq!(heap.realm(), parent);
    }
    let empty = RealmSetup::new(None, &[]);
    assert_eq!(empty.capacity(&host, &mut budget).unwrap(), (0, 0));
    let child = install_child(&host, &mut budget, &mut heap, &empty).unwrap();
    assert_ne!(heap.realm_of(child).unwrap(), parent);
    assert!(
        heap.own_units(&host, &mut budget, child, &b"first".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// The same fuel allowance covers bootstrap and every grant. Exhaustion
/// on the last charge discards the child. Cancellation still stops planning.
#[test]
fn child_grants_are_metered() {
    let host = Services::default();
    let setup = RealmSetup::new(Some("group"), &[("home", HostBinding::Global)])
        .with_globals(&[("alias", HostBinding::Global)])
        .with_children(&[("child", &[("here", HostBinding::Global)])]);
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    install_child(&host, &mut budget, &mut heap, &setup).unwrap();
    let required = budget.used(Resource::Fuel);
    for limit in [required - 1, required] {
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let before = heap.slot_count().unwrap();
        let parent = heap.realm();
        let result = install_child(&host, &mut budget, &mut heap, &setup);
        if limit == required {
            assert_ne!(heap.realm_of(result.unwrap()).unwrap(), parent);
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(heap.slot_count().unwrap(), before);
        }
        assert_eq!(heap.realm(), parent);
    }
    host.cancel.store(true, Relaxed);
    assert!(matches!(
        setup.capacity(&host, &mut budget),
        Err(Fault::Cancelled)
    ));
}

/// Planning counts every property, including empty objects. Equal method
/// names on distinct targets produce independently revocable identities.
#[test]
fn named_children_and_global_methods() {
    const SERVICE: ExtensionId = ExtensionId::new(4);
    const EMIT: HostBinding = HostBinding::Function {
        arity: 1,
        service: SERVICE,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        for (group, slots, units, fuel) in [(Some("group"), 27, 49, 7), (None, 24, 44, 6)] {
            let host = Services::default();
            let setup = RealmSetup::new(group, &[("home", HostBinding::Global)])
                .with_globals(&[("emit", EMIT)])
                .with_children(&[
                    ("sink", &[("emit", EMIT), ("home", HostBinding::Global)]),
                    ("\u{1f310}", &[]),
                ]);
            let mut budget = Budget::new(&policy);
            assert_eq!(setup.capacity(&host, &mut budget).unwrap(), (slots, units));
            assert_eq!(budget.used(Resource::Fuel), fuel);
            let mut heap = ready(initialize(&host, &mut budget)).unwrap();
            let target = install_child(&host, &mut budget, &mut heap, &setup).unwrap();
            heap.enter_realm(heap.realm_of(target).unwrap()).unwrap();
            let global = heap.intrinsic(Intrinsic::Global).unwrap();
            assert_eq!(grant(&host, &mut budget, &heap, target, "home"), global);
            let sink = grant(&host, &mut budget, &heap, target, "sink");
            let empty = grant(&host, &mut budget, &heap, target, "\u{1f310}");
            assert_ne!(empty, sink);
            let prototype = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
            for object in [sink, empty] {
                assert_eq!(heap.prototype(object).unwrap(), Some(prototype));
            }
            assert_eq!(grant(&host, &mut budget, &heap, sink, "home"), global);
            let top = grant(&host, &mut budget, &heap, global, "emit");
            let nested = grant(&host, &mut budget, &heap, sink, "emit");
            assert_ne!(top, nested);
            bind(&host, &mut budget, &mut heap, nested, None).unwrap();
            assert_eq!(heap.kind(nested).unwrap(), ObjectKind::HostFunction(None));
            assert_eq!(
                heap.kind(top).unwrap(),
                ObjectKind::HostFunction(Some(SERVICE))
            );
        }
    }
}
