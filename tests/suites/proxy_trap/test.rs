//! Shared proxy trap lookup and nested native results.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_proxy_trap::{
    Method, descriptor, has_key, has_named, lookup, method, read_key, read_key_v, read_named,
    read_named_as, read_named_v, reflect,
};
use jillclimb_typed_array::{Buffer, TypedArray};
use jillclimb_value::{BigIntId, PropertyKey, Value};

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
    heap.set_kind(original, ObjectKind::Ordinary).unwrap();
    assert!(matches!(
        reflect(&heap, ReflectMethod::Get, Arguments::None, ()),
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
    let parent = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: None,
            },
            None,
        )
        .unwrap();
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
    let parent = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: None,
            },
            None,
        )
        .unwrap();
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
    heap.set_kind(callee, ObjectKind::Ordinary).unwrap();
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
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: None,
        };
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
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: None,
            },
            None,
        )
        .unwrap();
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
        let result = ready(read_key_v(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            text,
            key,
        ));
        if fuel == spent {
            assert!(matches!(result, Ok(CallStep::Call { .. })));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        }
        assert_eq!(heap.slot_count().unwrap(), count);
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
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: None,
            },
            None,
        )
        .unwrap();
    let shape = Buffer::new(1, None).unwrap();
    let mut buffers = Buffers::new();
    let id = ready(buffers.prepare(&Local, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    let buffer = heap
        .create_object(&Local, &mut budget, ObjectKind::ArrayBuffer(id), None)
        .unwrap();
    let view = TypedArray::new(ElementType::Uint8, shape, 0, None).unwrap();
    let kind = ObjectKind::TypedArray { buffer, view };
    let array = heap
        .create_object(&Local, &mut budget, kind, Some(proxy))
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
            heap.set_export(&Local, &mut budget, cell, value).unwrap();
            assert!(matches!(
                ready(read_named(&Local, &mut budget, &mut heap, target, &[120])).unwrap(),
                CallStep::Complete(BuiltinStep::Return(actual)) if actual == value
            ));
        }
    }
}
