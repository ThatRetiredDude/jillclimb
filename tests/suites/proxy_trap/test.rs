//! Shared proxy trap lookup and nested native results.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_proxy_trap::{
    Method, Reflect, descriptor, has_key, has_named, has_staged, lookup, method, read_key,
    read_key_v, read_named, read_named_as, read_named_v, reflect, try_read_named,
};
use jillclimb_typed_array::Buffer;
use jillclimb_value::{BigIntId, PropertyKey, Value};

struct Signal {
    polls: AtomicUsize,
    stop: usize,
}

impl Host for Signal {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        self.polls.fetch_add(1, Ordering::Relaxed) == self.stop
    }
}

impl HeapHost for Signal {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

/// Simulate an unvalidated native root without modifying a published function.
fn wrong_reflect_root(
    heap: &mut jillclimb_heap::Heap<Local>,
    budget: &mut Budget,
    name: Intrinsic,
) {
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let original = heap.intrinsic(name).unwrap();
    assert_eq!(
        heap.replace_kind(&Local, budget, original, kind),
        Err(Fault::InvalidState)
    );
    ready(heap.reserve(&Local, budget, Intrinsic::ALL.len() + 3, 0)).unwrap();
    let mut batch = heap.batch();
    batch
        .append_roots(&Local, budget, std::num::NonZeroU32::MIN)
        .unwrap();
    let wrong = batch.create_object(&Local, budget, kind, None).unwrap();
    batch.install_intrinsic(name, wrong).unwrap();
    batch.commit();
}

fn proxy_kind<H>(heap: &jillclimb_heap::Heap<H>) -> ObjectKind
where
    H: HeapHost,
    H::Error: core::fmt::Debug,
{
    let target = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target,
            handler: target,
        }),
    }
}

/// Own properties precede exotic ancestors. An inherited getter or
/// intercepted Get still receives the original handler as receiver.
#[test]
fn handler_lookup() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 8, 6)).unwrap();
    let object = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let exotic = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target: object,
            handler: object,
        }),
    };
    let proxy = heap
        .create_object(&Local, &mut budget, exotic, None)
        .unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    let handler = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let slots = ProxySlots {
        target: object,
        handler,
    };
    let key = heap.intern_str(&Local, &mut budget, "apply").unwrap();
    let original = heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let CallStep::Call { callee, args, .. } = ready(lookup(
        &Local,
        &mut budget,
        &mut heap,
        slots,
        ReflectMethod::Apply,
    ))
    .unwrap() else {
        panic!("missing internal Get");
    };
    assert_eq!(callee, original);
    assert_eq!(
        args.as_ref(),
        [
            Value::Object(proxy),
            Value::String(key),
            Value::Object(handler)
        ]
    );
    let get = Descriptor {
        configurable: true,
        enumerable: true,
        kind: Kind::Accessor {
            get: Some(original),
            set: None,
        },
    };
    let key = PropertyKey::String(key);
    assert!(
        heap.define(&Local, &mut budget, parent, key, get.into())
            .unwrap()
    );
    let CallStep::Call {
        callee,
        args,
        receiver,
        ..
    } = ready(lookup(
        &Local,
        &mut budget,
        &mut heap,
        slots,
        ReflectMethod::Apply,
    ))
    .unwrap()
    else {
        panic!("missing getter");
    };
    assert_eq!(callee, original);
    assert_eq!(receiver, Value::Object(handler));
    assert!(args.as_ref().is_empty());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            handler,
            key,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    assert!(matches!(
        ready(lookup(
            &Local,
            &mut budget,
            &mut heap,
            slots,
            ReflectMethod::Apply
        ))
        .unwrap(),
        CallStep::Complete(BuiltinStep::Return(Value::Null))
    ));
    assert_eq!(method(&heap, Value::Null).unwrap(), Method::Absent);
    assert_eq!(
        method(&heap, Value::Object(original)).unwrap(),
        Method::Trap(original)
    );
    assert_eq!(
        method(&heap, Value::Object(proxy)).unwrap(),
        Method::Invalid
    );
    wrong_reflect_root(&mut heap, &mut budget, Intrinsic::ReflectGet);
    assert!(matches!(
        reflect(
            &heap,
            proxy,
            Reflect::Get {
                key: key.into(),
                receiver: None
            },
            ()
        ),
        Err(Fault::InvalidState)
    ));
}

/// Internal descriptor results can inherit arbitrary guest accessors.
/// Mixed fields or getters in their own data indicate invalid state.
#[test]
fn own_only_descriptor() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let parent = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let func = heap.intrinsic(Intrinsic::Object).unwrap();
    ready(heap.reserve(&Local, &mut budget, 32, 96)).unwrap();
    let accessor = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(func),
            set: None,
        },
    };
    for name in ["get", "value"] {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
        assert!(
            heap.define(&Local, &mut budget, parent, key, accessor.into())
                .unwrap()
        );
    }
    for desc in [accessor, Descriptor::data(Value::Number(-0.0))] {
        let object =
            jillclimb_descriptor_value::from_descriptor(&Local, &mut budget, &mut heap, desc)
                .unwrap();
        let value = Value::Object(object);
        let got = descriptor(&Local, &mut budget, &heap, value)
            .unwrap()
            .unwrap();
        assert_eq!(got.configurable, desc.configurable);
        assert_eq!(got.enumerable, desc.enumerable);
        let extra = match got.kind {
            Kind::Accessor {
                get: Some(id),
                set: None,
            } if id == func => "value",
            Kind::Data {
                value,
                writable: true,
            } if value.same_value(Value::Number(-0.0)) => "get",
            _ => panic!("unexpected internal descriptor"),
        };
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, extra).unwrap());
        for desc in [Descriptor::data(Value::Undefined), accessor] {
            assert!(
                heap.define(&Local, &mut budget, object, key, desc.into())
                    .unwrap()
            );
            assert!(matches!(
                descriptor(&Local, &mut budget, &heap, value),
                Err(Fault::InvalidState)
            ));
        }
    }
}

/// Decode absence separately from malformed internal descriptor results.
/// A complete accessor needs both flags and callable or undefined endpoints.
#[test]
fn descriptor_admission() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let has = heap.intrinsic(Intrinsic::ReflectHas).unwrap();
    assert!(
        descriptor(&Local, &mut budget, &heap, Value::Undefined)
            .unwrap()
            .is_none()
    );
    for invalid in [Value::Null, Value::Object(has)] {
        assert!(matches!(
            descriptor(&Local, &mut budget, &heap, invalid),
            Err(Fault::InvalidState)
        ));
    }
    ready(heap.reserve(&Local, &mut budget, 16, 48)).unwrap();
    let id = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    for (name, value) in [
        ("enumerable", Value::Boolean(false)),
        ("configurable", Value::Boolean(true)),
        ("get", Value::Undefined),
        ("set", Value::Object(id)),
        ("set", Value::Object(has)),
    ] {
        assert!(matches!(
            descriptor(&Local, &mut budget, &heap, Value::Object(id)),
            Err(Fault::InvalidState)
        ));
        let name = heap.intern_str(&Local, &mut budget, name).unwrap();
        assert!(
            heap.define(
                &Local,
                &mut budget,
                id,
                PropertyKey::String(name),
                Descriptor::data(value).into(),
            )
            .unwrap()
        );
    }
    let actual = descriptor(&Local, &mut budget, &heap, Value::Object(id)).unwrap();
    assert!(matches!(
        actual,
        Some(Descriptor {
            enumerable: false,
            configurable: true,
            kind: Kind::Accessor { get: None, set: Some(setter) },
        }) if setter == has
    ));
}

/// An absent ordinary property needs no allocation. An inherited proxy
/// still receives an uninterned key with its exact UTF-16 spelling.
#[test]
fn uninterned_name() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let receiver = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let keys = [0xd800, 0x61];
    let count = heap.slot_count().unwrap();
    assert!(heap.find(&Local, &mut budget, &keys).unwrap().is_none());
    assert!(matches!(
        ready(read_named(&Local, &mut budget, &mut heap, receiver, &keys)).unwrap(),
        CallStep::Complete(BuiltinStep::Return(Value::Undefined))
    ));
    assert_eq!(heap.slot_count().unwrap(), count);
    let kind = proxy_kind(&heap);
    let parent = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    assert!(
        heap.set_prototype(&Local, &mut budget, receiver, Some(parent))
            .unwrap()
    );
    let CallStep::Call {
        callee,
        args: Arguments::Three([owner, Value::String(key), this]),
        ..
    } = ready(read_named(&Local, &mut budget, &mut heap, receiver, &keys)).unwrap()
    else {
        panic!("missing inherited Get")
    };
    assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
    assert_eq!(owner, Value::Object(parent));
    assert_eq!(this, Value::Object(receiver));
    assert_eq!(heap.string(key).unwrap(), keys);
}

/// Protected reads preserve the exact symbol on an inherited proxy.
/// A failed dispatch cannot publish a newly interned string key.
#[test]
fn intercepted_keys() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
    let kind = proxy_kind(&heap);
    let parent = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let receiver = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let symbol = heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    let key = PropertyKey::Symbol(symbol);
    let this = Value::Number(17.0);
    let CallStep::Call { callee, args, .. } =
        read_key(&Local, &mut budget, &heap, receiver, key, this).unwrap()
    else {
        panic!("missing protected symbol read")
    };
    assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
    assert_eq!(
        args.as_ref(),
        [Value::Object(parent), Value::Symbol(symbol), this]
    );
    let own = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(callee),
            set: None,
        },
    };
    assert!(
        heap.define(&Local, &mut budget, receiver, key, own.into())
            .unwrap()
    );
    assert!(matches!(
        read_key(&Local, &mut budget, &heap, receiver, key, this).unwrap(),
        CallStep::Call { receiver, args: Arguments::None, .. } if receiver == this
    ));
    wrong_reflect_root(&mut heap, &mut budget, Intrinsic::ReflectGet);
    let count = heap.slot_count().unwrap();
    let units = [0xd800, 0x30];
    assert!(matches!(
        ready(read_named(&Local, &mut budget, &mut heap, receiver, &units)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), count);
    assert!(heap.find(&Local, &mut budget, &units).unwrap().is_none());
}

/// Primitive receivers survive both an intercepted UTF-16 name and
/// an ordinary accessor that later shadows the proxy.
#[test]
fn named_primitive_receiver() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 4, 2)).unwrap();
        let kind = proxy_kind(&heap);
        let proxy = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let proto = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(proxy))
            .unwrap();
        let original = Value::BigInt(BigIntId::new(0));
        let units = [0xdfff, 0x2f];
        assert!(heap.find(&Local, &mut budget, &units).unwrap().is_none());
        let CallStep::Call {
            callee,
            args: Arguments::Three([target, Value::String(key), receiver]),
            ..
        } = ready(read_named_as(
            &Local,
            &mut budget,
            &mut heap,
            proto,
            &units,
            original,
        ))
        .unwrap()
        else {
            panic!("missing intercepted read");
        };
        assert_eq!(target, Value::Object(proxy));
        assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        assert_eq!(receiver, original);
        assert_eq!(heap.string(key).unwrap(), units);
        let shadow = Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(callee),
                set: None,
            },
        };
        assert!(
            heap.define(
                &Local,
                &mut budget,
                proto,
                PropertyKey::String(key),
                shadow.into()
            )
            .unwrap()
        );
        assert!(
            matches!(ready(read_named_as(&Local,&mut budget,&mut heap,proto,&units,original)).unwrap(),
            CallStep::Call {receiver, args:Arguments::None, ..} if receiver==original)
        );
    }
}

/// Virtual string properties shadow proxy ancestors. A wrapper cannot
/// escape through a callback, including after any failed fuel charge.
#[test]
fn temporary_wrapper() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 6, 8)).unwrap();
    let prototype = heap.intrinsic(Intrinsic::StringPrototype).unwrap();
    let kind = proxy_kind(&heap);
    let proxy = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    assert!(
        heap.set_prototype(&Local, &mut budget, prototype, Some(proxy))
            .unwrap()
    );
    let text = Value::String(heap.intern(&Local, &mut budget, &[0xd800, 0x61]).unwrap());
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    let key = PropertyKey::Symbol(symbol);
    let count = heap.slot_count().unwrap();

    for value in [Value::Null, Value::Undefined] {
        assert!(matches!(
            ready(read_key_v(&Local, &mut budget, &mut heap, value, key)).unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
        assert!(matches!(
            ready(read_named_v(&Local, &mut budget, &mut heap, value, &[])).unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
    }
    let step = ready(read_named_v(&Local, &mut budget, &mut heap, text, &[0x30])).unwrap();
    let CallStep::Complete(BuiltinStep::Return(Value::String(unit))) = step else {
        panic!("missing string index")
    };
    assert_eq!(heap.string(unit).unwrap(), [0xd800]);
    let before = budget.used(Resource::Fuel);
    let step = ready(read_key_v(&Local, &mut budget, &mut heap, text, key)).unwrap();
    let spent = budget.used(Resource::Fuel) - before;
    let CallStep::Call { args, .. } = step else {
        panic!("missing symbol read")
    };
    assert_eq!(
        args.as_ref(),
        [Value::Object(proxy), Value::Symbol(symbol), text]
    );
    assert_eq!(heap.slot_count().unwrap(), count);
    assert!(spent > 0);
    for fuel in 0..=spent {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut copy = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
        let result = ready(read_key_v(&Local, &mut budget, &mut copy, text, key));
        if fuel == spent {
            assert!(matches!(result, Ok(CallStep::Call { .. })));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        }
        assert_eq!(copy.slot_count().unwrap(), count);
    }
    let name = [0xdc00, 0xd800];
    let step = ready(read_named_v(&Local, &mut budget, &mut heap, text, &name)).unwrap();
    let CallStep::Call {
        args: Arguments::Three([owner, Value::String(id), receiver]),
        ..
    } = step
    else {
        panic!("missing named read")
    };
    assert_eq!(owner, Value::Object(proxy));
    assert_eq!(receiver, text);
    assert_eq!(heap.string(id).unwrap(), name);
    assert_eq!(heap.slot_count().unwrap(), count + 1);
}

/// Presence ignores getters and preserves symbol identity. Integer indices
/// stop at the typed array, even when a proxy follows it on the chain.
#[test]
fn inherited_presence() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 8, 16)).unwrap();
    let kind = proxy_kind(&heap);
    let proxy = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let shape = Buffer::new(1, None).unwrap();
    let mut buffers = Buffers::new();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let array = ready(heap.create_buffer_alias(
        &Local,
        &mut budget,
        &buffers,
        buffer,
        jillclimb_heap::BufferAlias::Elements {
            element: ElementType::Uint8,
            byte_offset: 0,
            length: None,
        },
        Some(proxy),
    ))
    .unwrap()
    .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(array))
        .unwrap();
    let has = heap.intrinsic(Intrinsic::ReflectHas).unwrap();
    let count = heap.slot_count().unwrap();
    for i in (100_000..100_032).chain([0]) {
        let units: Vec<_> = i.to_string().encode_utf16().collect();
        let index = Value::Number(f64::from(i));
        let named = ready(has_named(&Local, &mut budget, &mut heap, child, &units)).unwrap();
        let mut batch = heap.batch();
        let key = batch.intern(&Local, &mut budget, &units).unwrap();
        let staged =
            jillclimb_proxy_trap::has_staged(&Local, &mut budget, batch, child, key).unwrap();
        for step in [named, staged] {
            let CallStep::Call { callee, args, .. } = step else {
                panic!("expected indexed Has")
            };
            assert_eq!(callee, has);
            assert_eq!(args.as_ref(), [Value::Object(array), index]);
        }
        let step = ready(read_named(&Local, &mut budget, &mut heap, child, &units)).unwrap();
        let CallStep::Call { args, .. } = step else {
            panic!("expected indexed Get")
        };
        assert_eq!(
            args.as_ref(),
            [Value::Object(array), index, Value::Object(child)]
        );
        assert_eq!(heap.slot_count().unwrap(), count);
    }
    for name in ["-0", "-1", "NaN", "Infinity", "0.25"] {
        let units: Vec<_> = name.encode_utf16().collect();
        assert!(matches!(
            ready(has_named(&Local, &mut budget, &mut heap, child, &units)).unwrap(),
            CallStep::Complete(BuiltinStep::Return(Value::Boolean(false)))
        ));
        assert!(matches!(
            ready(read_named(&Local, &mut budget, &mut heap, child, &units)).unwrap(),
            CallStep::Complete(BuiltinStep::Return(Value::Undefined))
        ));
    }
    assert_eq!(heap.slot_count().unwrap(), count);
    for name in ["01", "1.0", "9007199254740993"] {
        let units: Vec<_> = name.encode_utf16().collect();
        let step = ready(has_named(&Local, &mut budget, &mut heap, child, &units)).unwrap();
        let CallStep::Call {
            callee,
            args: Arguments::Two([owner, Value::String(key)]),
            ..
        } = step
        else {
            panic!("expected protected presence check")
        };
        assert_eq!(callee, has);
        assert_eq!(owner, Value::Object(proxy));
        assert_eq!(heap.string(key).unwrap(), units);
    }
    let symbol = heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    let key = PropertyKey::Symbol(symbol);
    let step = has_key(&Local, &mut budget, &heap, child, key).unwrap();
    let CallStep::Call { callee, args, .. } = step else {
        panic!("missing protected Has")
    };
    assert_eq!(callee, has);
    assert_eq!(args.as_ref(), [Value::Object(proxy), Value::Symbol(symbol)]);
    let desc = Descriptor {
        kind: Kind::Accessor {
            get: Some(callee),
            set: None,
        },
        enumerable: false,
        configurable: true,
    };
    assert!(
        heap.define(&Local, &mut budget, array, key, desc.into())
            .unwrap()
    );
    assert!(matches!(
        has_key(&Local, &mut budget, &heap, child, key).unwrap(),
        CallStep::Complete(BuiltinStep::Return(Value::Boolean(true)))
    ));
}

/// An inherited live export exists before module initialization. Reading it
/// must throw, then follow the cell after the binding receives its value.
#[test]
fn inherited_module_binding() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let ns = ready(heap.create_namespace(&Local, &mut budget, 0)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 4, 1)).unwrap();
        let name = heap.intern(&Local, &mut budget, &[120]).unwrap();
        let key = PropertyKey::String(name);
        let mut batch = heap.batch();
        let cell = batch.create_export(&Local, &mut budget, 1, None).unwrap();
        batch.commit();
        heap.prepend_export(
            &Local,
            &mut budget,
            ns,
            name,
            jillclimb_heap::NamespaceTarget::Cell(cell),
        )
        .unwrap();
        let target = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(ns))
            .unwrap();
        assert!(matches!(
            has_key(&Local, &mut budget, &heap, target, key).unwrap(),
            CallStep::Complete(BuiltinStep::Return(Value::Boolean(true)))
        ));
        assert!(matches!(
            read_key(
                &Local,
                &mut budget,
                &heap,
                target,
                key,
                Value::Object(target)
            )
            .unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Reference))
        ));
        for value in [Value::Undefined, Value::Number(9.0)] {
            heap.edit_export(cell, 1)
                .unwrap()
                .set(&Local, &mut budget, value)
                .unwrap();
            assert!(matches!(
                ready(read_named(&Local, &mut budget, &mut heap, target, &[120])).unwrap(),
                CallStep::Complete(BuiltinStep::Return(actual)) if actual == value
            ));
        }
    }
}

/// A staged Has request must validate its original Reflect method before
/// publishing the spelling. Failure leaves the key available for retry.
#[test]
fn retry_staged_has() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let units = [0x123, 0xdc00, 0];
        ready(heap.reserve(&Local, &mut budget, 2, units.len())).unwrap();
        let kind = proxy_kind(&heap);
        let proxy = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let has = heap.intrinsic(Intrinsic::ReflectHas).unwrap();
        let primary = heap.realm();
        wrong_reflect_root(&mut heap, &mut budget, Intrinsic::ReflectHas);
        let malformed = heap.realm();
        let count = heap.slot_count().unwrap();
        assert!(
            try_read_named(&Local, &mut budget, &heap, proxy, &units)
                .unwrap()
                .is_none()
        );
        assert_eq!(heap.slot_count().unwrap(), count);
        let mut batch = heap.batch();
        let key = batch.intern(&Local, &mut budget, &units).unwrap();
        assert!(matches!(
            has_staged(&Local, &mut budget, batch, proxy, key),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), count);
        assert!(heap.find(&Local, &mut budget, &units).unwrap().is_none());
        heap.enter_realm(primary).unwrap();
        let CallStep::Call { callee, args, .. } =
            ready(has_named(&Local, &mut budget, &mut heap, proxy, &units)).unwrap()
        else {
            panic!("missing proxy request")
        };
        assert_eq!(callee, has);
        let Arguments::Two([owner, Value::String(name)]) = args else {
            panic!("missing staged spelling")
        };
        assert_eq!(owner, Value::Object(proxy));
        assert_eq!(heap.string(name).unwrap(), units);
        let spelling = heap.string(name).unwrap();
        let Some(CallStep::Call { callee, args, .. }) =
            try_read_named(&Local, &mut budget, &heap, proxy, spelling).unwrap()
        else {
            panic!("missing existing key")
        };
        assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        assert_eq!(args.as_ref(), [owner, Value::String(name), owner]);
        heap.enter_realm(malformed).unwrap();
        assert!(matches!(
            ready(has_named(&Local, &mut budget, &mut heap, proxy, &units)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.string(name).unwrap(), units);
        assert_eq!(heap.slot_count().unwrap(), count + 1);
    }
}

/// A one-shot stop at the final check of named Get or staged Has
/// must keep the fuel charge and roll back the newly interned key.
#[test]
fn cancellation_before_key_commit() {
    for policy in [Policy::default(), Policy::permissive()] {
        for staged in [false, true] {
            let mut host = Signal {
                polls: AtomicUsize::new(0),
                stop: usize::MAX,
            };
            let mut fuel = 0;
            for cancel in [false, true] {
                host.polls.store(0, Ordering::Relaxed);
                let mut budget = Budget::new(&policy);
                let mut heap = ready(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
                let units = [0xd801, 0x2f];
                ready(heap.reserve(&host, &mut budget, 2, units.len())).unwrap();
                let kind = proxy_kind(&heap);
                let proxy = heap.create_object(&host, &mut budget, kind, None).unwrap();
                let count = heap.slot_count().unwrap();
                let result = if staged {
                    let mut batch = heap.batch();
                    let key = batch.intern(&host, &mut budget, &units).unwrap();
                    has_staged(&host, &mut budget, batch, proxy, key)
                } else {
                    ready(read_named(&host, &mut budget, &mut heap, proxy, &units))
                };
                if cancel {
                    assert!(matches!(result, Err(Fault::Cancelled)));
                    assert_eq!(heap.slot_count().unwrap(), count);
                    assert_eq!(budget.used(Resource::Fuel), fuel);
                    assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
                } else {
                    assert!(matches!(result, Ok(CallStep::Call { .. })));
                    assert_eq!(heap.slot_count().unwrap(), count + 1);
                    fuel = budget.used(Resource::Fuel);
                    host.stop = host.polls.load(Ordering::Relaxed) - 1;
                }
            }
        }
    }
}

/// Omitting the receiver selects the target. Explicit undefined must
/// survive dispatch, and a definition cannot repeat guest key conversion.
#[test]
fn protected_operands() {
    let id = jillclimb_value::ObjectId::new(0);
    let key = PropertyKey::String(jillclimb_value::StringId::new(1)).into();
    assert!(matches!(
        Reflect::Get {
            key,
            receiver: None
        }
        .parts(id),
        (jillclimb_intrinsic::RetainedReflect::Get, Arguments::Two(_))
    ));
    assert!(matches!(
        Reflect::Get {
            key,
            receiver: Some(Value::Undefined)
        }
        .parts(id),
        (
            jillclimb_intrinsic::RetainedReflect::Get,
            Arguments::Three([_, _, Value::Undefined])
        )
    ));
    assert!(jillclimb_proxy_trap::DefinitionKey::from_primitive(Value::Object(id)).is_none());
    let key = jillclimb_proxy_trap::DefinitionKey::from_primitive(Value::Boolean(false)).unwrap();
    assert!(matches!(
        Reflect::DefineProperty {
            key,
            attributes: id
        }
        .parts(id),
        (
            jillclimb_intrinsic::RetainedReflect::DefineProperty,
            Arguments::Three([_, Value::Boolean(false), _])
        )
    ));
}

/// Only the issuing heap may forward a suspended proxy lookup, even
/// when both heaps have live callable objects at the saved positions.
#[test]
fn proxy_call_stays_on_its_heap() {
    use jillclimb_proxy_call::{begin, resume};

    let prepare = || {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 2, 2)).unwrap();
        let target = heap.intrinsic(Intrinsic::ReflectGet).unwrap();
        let kind = proxy_kind(&heap);
        let handler = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let kind = ObjectKind::Proxy {
            slots: Some(ProxySlots { target, handler }),
            kind: ProxyKind::Function,
        };
        let proxy = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let call = jillclimb_call::Call {
            receiver: Value::Object(proxy),
            new_target: None,
            args: &[],
        };
        let construct = jillclimb_call::Call {
            new_target: Some(target),
            ..call
        };
        for (id, request) in [(target, call), (handler, call), (proxy, construct)] {
            let step = ready(begin(&Local, &mut budget, &mut heap, id, request));
            assert!(matches!(step, Err(Fault::InvalidState)));
        }
        let CallStep::Call { resume, .. } =
            ready(begin(&Local, &mut budget, &mut heap, proxy, call)).unwrap()
        else {
            panic!("missing intercepted apply lookup")
        };
        (heap, budget, target, resume)
    };
    let (mut heap, mut budget, target, next) = prepare();
    let (mut peer, mut other, alias, _) = prepare();
    assert_eq!(alias, target);
    let before = other.used(Resource::Fuel);
    let memory = other.used(Resource::MemoryBytes);
    for result in [
        Ok(Value::Undefined),
        Ok(Value::Object(alias)),
        Err(Value::Object(alias)),
    ] {
        let reply = ready(resume(&Local, &mut other, &mut peer, next, &[], result));
        assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
        assert_eq!(other.used(Resource::Fuel), before);
        assert_eq!(other.used(Resource::MemoryBytes), memory);
    }
    let fuel = budget.used(Resource::Fuel);
    let live = budget.used(Resource::MemoryBytes);
    // Neither implicit forwarding nor a callable trap may acquire
    // arguments that were absent at proxy dispatch.
    for result in [Ok(Value::Undefined), Ok(Value::Object(target))] {
        let reply = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            &[Value::Number(12.0)],
            result,
        ));
        assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), live);
    }
    let CallStep::Forward {
        callee,
        resume: done,
        ..
    } = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        &[],
        Ok(Value::Undefined),
    ))
    .unwrap()
    else {
        panic!("missing forwarded call")
    };
    assert_eq!(callee, target);
    assert!(done.forwards());
    let reply = Ok(Value::Object(target));
    assert!(matches!(
        ready(resume(&Local, &mut other, &mut peer, done, &[], reply)),
        Err(Fault::InvalidState)
    ));
    let local = ready(resume(&Local, &mut budget, &mut heap, done, &[], reply)).unwrap();
    assert!(
        matches!(local, CallStep::Complete(BuiltinStep::Return(Value::Object(id))) if id == target)
    );
}
