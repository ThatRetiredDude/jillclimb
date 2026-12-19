#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_descriptor_read::Read;
use jillclimb_descriptor_value::{
    LengthError, SLOTS, UNITS, from_descriptor, normalize_length, publish,
};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Only an explicit data value on an array's length undergoes numeric
/// conversion. Invalid or incompatible values preserve the original update.
#[test]
fn array_length() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 4, 6)).unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: false,
            },
            None,
        )
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    for (input, expected) in [
        (Value::Null, Ok(0.0)),
        (Value::Number(-0.0), Ok(0.0)),
        (Value::Boolean(true), Ok(1.0)),
        (Value::Number(f64::from(u32::MAX)), Ok(f64::from(u32::MAX))),
        (Value::Number(4_294_967_296.0), Err(LengthError::OutOfRange)),
        (Value::Number(1.2), Err(LengthError::OutOfRange)),
        (Value::Number(-1.0), Err(LengthError::OutOfRange)),
        (Value::Undefined, Err(LengthError::OutOfRange)),
        (
            Value::Symbol(symbol),
            Err(LengthError::CannotConvertToNumber),
        ),
    ] {
        let mut update = Partial::value(input);
        assert_eq!(
            normalize_length(&Local, &mut budget, &heap, object, key, &mut update).unwrap(),
            None
        );
        assert!(matches!(update.change, Change::Data { value: v, .. } if v.same_value(input)));
        let error = normalize_length(&Local, &mut budget, &heap, array, key, &mut update).unwrap();
        let Change::Data { value: after, .. } = update.change else {
            panic!()
        };
        match expected {
            Ok(n) => {
                assert_eq!(error, None);
                assert!(after.same_value(Value::Number(n)));
            }
            Err(kind) => {
                assert_eq!(error, Some(kind));
                assert!(after.same_value(input));
            }
        }
    }
}

/// Conversion includes inherited fields, even when non-enumerable. Explicit
/// undefined is present, so mixing it with accessor fields is invalid.
#[test]
fn inherited_attributes() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 12, 30)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "enumerable").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            key,
            Partial::value(Value::Number(1.0))
        )
        .unwrap()
    );
    let get = PropertyKey::String(heap.intern_str(&Local, &mut budget, "get").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            object,
            get,
            Partial::value(Value::Undefined)
        )
        .unwrap()
    );
    let Read::Complete(descriptor) =
        jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap()
    else {
        panic!("expected an accessor descriptor")
    };
    assert_eq!(descriptor.enumerable, Some(true));
    assert_eq!(descriptor.configurable, None);
    assert!(matches!(descriptor.change, Change::Getter(None)));
    let value = PropertyKey::String(heap.intern_str(&Local, &mut budget, "value").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            value,
            Partial::value(Value::Undefined)
        )
        .unwrap()
    );
    assert!(matches!(
        jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap(),
        Read::Invalid
    ));
}

/// Sparse descriptors preserve missing fields and explicit undefined.
/// Only guest-visible records inherit the mutable Object prototype.
#[test]
fn sparse_descriptors() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 8;
    ready(heap.reserve(&Local, &mut budget, count, 8)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, parent)
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "value").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            key,
            Partial::value(Value::Null)
        )
        .unwrap()
    );
    let update = Partial {
        configurable: Some(false),
        enumerable: None,
        change: Change::Setter(None),
    };
    let builtin = Builtin::Reflect(ReflectMethod::DefineProperty);
    let id = heap
        .create_object(&Local, &mut budget, ObjectKind::Builtin(builtin), None)
        .unwrap();
    heap.install_intrinsic(builtin.original().unwrap(), id)
        .unwrap();
    let CallStep::Call { args, .. } = ready(jillclimb_descriptor_value::request(
        &Local,
        &mut budget,
        &mut heap,
        parent,
        key,
        update,
        (),
    ))
    .unwrap() else {
        panic!("missing definition")
    };
    let [_, _, Value::Object(internal)] = args.as_ref() else {
        panic!("missing attributes")
    };
    let guest = ready(publish(&Local, &mut budget, &mut heap, update)).unwrap();
    for (object, prototype) in [(*internal, None), (guest, Some(parent))] {
        assert_eq!(heap.prototype(object).unwrap(), prototype);
        let mut keys = heap.own_keys(&Local, &mut budget, object).unwrap();
        for name in ["set", "configurable"] {
            let Some(PropertyKey::String(text)) =
                keys.next(&Local, &mut budget, &mut heap).unwrap()
            else {
                panic!("missing field")
            };
            assert_eq!(
                heap.string(text).unwrap(),
                name.encode_utf16().collect::<Vec<_>>()
            );
        }
        assert!(keys.next(&Local, &mut budget, &mut heap).unwrap().is_none());
        let decoded =
            jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap();
        if prototype.is_none() {
            let Read::Complete(got) = decoded else {
                panic!("expected internal descriptor")
            };
            assert_eq!(got.enumerable, None);
            assert_eq!(got.configurable, Some(false));
            assert!(matches!(got.change, Change::Setter(None)));
        } else {
            assert!(matches!(decoded, Read::Invalid));
        }
    }
    let before = heap.slot_count().unwrap();
    for update in [
        Partial::value(Value::Object(ObjectId::new(before))),
        Partial {
            change: Change::Getter(Some(parent)),
            ..Partial::default()
        },
    ] {
        assert!(matches!(
            ready(publish(&Local, &mut budget, &mut heap, update)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), before);
    }
}

/// Intercepted fields use Has before Get in descriptor order. Get
/// restarts on the original receiver even after its parent changes.
#[test]
fn intercepted_fields() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 8;
    ready(heap.reserve(&Local, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    for method in [ReflectMethod::Has, ReflectMethod::Get] {
        let builtin = Builtin::Reflect(method);
        let id = heap
            .create_object(&Local, &mut budget, ObjectKind::Builtin(builtin), None)
            .unwrap();
        heap.install_intrinsic(builtin.original().unwrap(), id)
            .unwrap();
    }
    let handler = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(jillclimb_heap::ProxySlots {
                    target: handler,
                    handler,
                }),
            },
            None,
        )
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    let mut read = jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap();
    for (name, method, returned) in [
        ("enumerable", ReflectMethod::Has, Value::Boolean(false)),
        ("configurable", ReflectMethod::Has, Value::Boolean(false)),
        ("value", ReflectMethod::Has, Value::Boolean(true)),
        ("value", ReflectMethod::Get, Value::Undefined),
    ] {
        let Read::Intercept(next) = read else {
            panic!("missing intercept")
        };
        // Neither Has nor Get can intern its spelling on a foreign heap.
        let mut other = Heap::new();
        let mut payer = Budget::new(&Policy::default());
        assert!(matches!(
            ready(next.intercept(&Local, &mut payer, &mut other)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(payer.used(Resource::Fuel), 0);
        assert_eq!(payer.used(Resource::MemoryBytes), 0);
        let CallStep::Call {
            callee,
            args,
            resume,
            ..
        } = ready(next.intercept(&Local, &mut budget, &mut heap)).unwrap()
        else {
            panic!("missing method call")
        };
        assert_eq!(
            heap.kind(callee).unwrap(),
            ObjectKind::Builtin(Builtin::Reflect(method))
        );
        let [Value::Object(receiver), Value::String(key)] = args.as_ref() else {
            panic!("wrong arguments")
        };
        assert_eq!(*receiver, object);
        assert_eq!(
            heap.string(*key).unwrap(),
            name.encode_utf16().collect::<Vec<_>>()
        );
        if name == "value" && method == ReflectMethod::Has {
            assert!(
                heap.set_prototype(&Local, &mut budget, object, None)
                    .unwrap()
            );
        }
        // A copied Has(true) result cannot authorize Get on another heap.
        assert!(matches!(
            resume.read(&Local, &mut payer, &mut other, Value::Boolean(true)),
            Err(Fault::InvalidState)
        ));
        read = resume
            .read(&Local, &mut budget, &mut heap, returned)
            .unwrap();
    }
    let Read::Complete(update) = read else {
        panic!("unresolved descriptor")
    };
    assert_eq!(update.enumerable, None);
    assert_eq!(update.configurable, None);
    assert!(matches!(
        update.change,
        Change::Data {
            value: Value::Undefined,
            writable: None
        }
    ));
}

/// A missing internal method aborts publication. A successful request
/// carries only the intended fields, on a private null prototype.
#[test]
fn internal_definition() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(heap.reserve(&Local, &mut budget, roots + 3, 1)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let name = heap.intern_str(&Local, &mut budget, "x").unwrap();
    let key = PropertyKey::String(name);
    let update = Partial {
        configurable: Some(false),
        ..Partial::default()
    };
    let before = heap.slot_count().unwrap();
    assert!(matches!(
        ready(jillclimb_descriptor_value::request(
            &Local,
            &mut budget,
            &mut heap,
            object,
            key,
            update,
            7
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), before);
    let builtin = Builtin::Reflect(ReflectMethod::DefineProperty);
    let id = heap
        .create_object(&Local, &mut budget, ObjectKind::Builtin(builtin), None)
        .unwrap();
    heap.install_intrinsic(builtin.original().unwrap(), id)
        .unwrap();
    let CallStep::Call {
        callee,
        args,
        resume,
        ..
    } = ready(jillclimb_descriptor_value::request(
        &Local,
        &mut budget,
        &mut heap,
        object,
        key,
        update,
        7,
    ))
    .unwrap()
    else {
        panic!()
    };
    assert_eq!(callee, id);
    assert_eq!(resume, 7);
    let [target, property, Value::Object(attributes)] = args.as_ref() else {
        panic!()
    };
    assert_eq!(*target, Value::Object(object));
    assert_eq!(*property, Value::String(name));
    assert_eq!(heap.prototype(*attributes).unwrap(), None);
    assert_eq!(
        heap.own_key_count(&Local, &mut budget, *attributes)
            .unwrap(),
        1
    );
    let Read::Complete(decoded) =
        jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, *attributes).unwrap()
    else {
        panic!("expected internal descriptor")
    };
    assert_eq!(decoded.configurable, Some(false));
    assert!(matches!(decoded.change, Change::Generic));
}

/// Materializing an accessor descriptor preserves the function's identity
/// without calling it. Missing accessors become explicit undefined values.
#[test]
fn accessor_roundtrip() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(heap.reserve(&Local, &mut budget, roots + 2 + SLOTS, UNITS)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let proto = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, proto)
        .unwrap();
    let function = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::Is)),
            None,
        )
        .unwrap();
    let descriptor = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(function),
            set: None,
        },
    };
    let mut batch = heap.batch();
    let object = from_descriptor(&Local, &mut budget, &mut batch, descriptor).unwrap();
    batch.commit();
    assert_eq!(heap.prototype(object).unwrap(), Some(proto));
    let Read::Complete(converted) =
        jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap()
    else {
        panic!("expected an accessor descriptor")
    };
    assert_eq!(converted.configurable, Some(true));
    assert_eq!(converted.enumerable, Some(false));
    assert!(
        matches!(converted.change, Change::Accessors { get: Some(id), set: None } if id == function)
    );
}

/// On a full heap, redefining an existing property and rejecting an
/// addition to a non-extensible object both require no storage growth.
#[test]
fn definition_without_growth() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 4, 3)).unwrap();
    let name = heap.intern_str(&Local, &mut budget, "key").unwrap();
    let key = PropertyKey::String(name);
    let target = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let attrs = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            target,
            key,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    heap.prevent_extensions(&Local, &mut budget, attrs).unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    for (object, expected) in [(target, true), (attrs, false)] {
        let result = ready(jillclimb_property_definition::define(
            &Local,
            &mut budget,
            &mut heap,
            object,
            Value::String(name),
            Value::Object(attrs),
        ))
        .unwrap();
        let CallStep::Complete(step) = result else {
            panic!("unexpected callback")
        };
        assert_eq!(step, BuiltinStep::Return(Value::Boolean(expected)));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// Read inherited fields in specification order. A malformed getter value
/// throws immediately, but a mixed descriptor is rejected only after set.
#[test]
fn getter_order() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 20, 64)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let getters = [
        "enumerable",
        "configurable",
        "value",
        "writable",
        "get",
        "set",
    ]
    .map(|name| {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
        let callee = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::Object(ObjectMethod::Is)),
                None,
            )
            .unwrap();
        let descriptor = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: Some(callee),
                set: None,
            },
        };
        assert!(
            heap.define(&Local, &mut budget, parent, key, descriptor.into())
                .unwrap()
        );
        (key, callee)
    });
    let mut read = jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap();
    for (index, (_, expected)) in getters.into_iter().enumerate() {
        let Read::Getter {
            callee,
            receiver,
            resume,
        } = read
        else {
            panic!("missing getter {index}");
        };
        assert_eq!(callee, expected);
        assert_eq!(receiver, object);
        if index == 4 {
            assert!(matches!(
                resume
                    .read(&Local, &mut budget, &mut heap, Value::Null)
                    .unwrap(),
                Read::Invalid
            ));
        }
        read = resume
            .read(&Local, &mut budget, &mut heap, Value::Undefined)
            .unwrap();
    }
    assert!(matches!(read, Read::Invalid));

    let Read::Getter { resume, .. } =
        jillclimb_descriptor_read::read(&Local, &mut budget, &mut heap, object).unwrap()
    else {
        panic!("missing enumerable getter");
    };
    for (key, _) in getters {
        assert!(heap.delete(&Local, &mut budget, parent, key).unwrap());
    }
    let Read::Complete(update) = resume
        .read(&Local, &mut budget, &mut heap, Value::Object(parent))
        .unwrap()
    else {
        panic!("observed stale attributes");
    };
    assert_eq!(update.enumerable, Some(true));
    assert_eq!(update.configurable, None);
    assert!(matches!(update.change, Change::Generic));
}
