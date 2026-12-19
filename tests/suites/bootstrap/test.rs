//! Observable properties of fresh realms and exception creation.
#![cfg(test)]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use jillclimb_bootstrap::{Pristine, additional_capacity, guest_error, initialize, populate};
use jillclimb_call::ErrorKind;
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{
    ArrayMethod, Builtin, CollatorMethod, FunctionMethod, Intrinsic, Key, ProxyMethod,
    ReflectMethod, WellKnownSymbol,
};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, RealmId, Value};

fn key(heap: &Heap<Local>, budget: &mut Budget, key: Key) -> PropertyKey {
    match key {
        Key::String(text) => PropertyKey::String(
            heap.find(&Local, budget, &text.encode_utf16().collect::<Vec<_>>())
                .unwrap()
                .unwrap(),
        ),
        Key::Symbol(symbol) => PropertyKey::Symbol(heap.well_known(symbol).unwrap()),
    }
}

fn own(heap: &Heap<Local>, budget: &mut Budget, root: Intrinsic, prop: Key) -> Descriptor {
    let p = key(heap, budget, prop);
    heap.own(&Local, budget, heap.intrinsic(root).unwrap(), p)
        .unwrap()
        .unwrap()
}

fn object(descriptor: Descriptor) -> ObjectId {
    let Kind::Data {
        value: Value::Object(object),
        ..
    } = descriptor.kind
    else {
        panic!("expected an own object property")
    };
    assert!(!descriptor.enumerable);
    object
}

/// Additional realms own distinct original objects but share all well-known
/// symbols. Both Object prototypes stay immutable across realm boundaries.
#[test]
fn additional_realm() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let (slots, units) = additional_capacity().unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let batch = populate(&Local, &mut budget, heap.batch(), NonZeroU32::MIN).unwrap();
    let realm = batch.realm();
    assert_ne!(realm, RealmId::PRIMARY);
    batch.commit();
    assert_eq!(heap.global_scope(realm).unwrap(), 1);
    for &name in Intrinsic::ALL {
        let first = heap.intrinsic_in(RealmId::PRIMARY, name).unwrap();
        let next = heap.intrinsic(name).unwrap();
        assert_ne!(first, next);
        assert_eq!(heap.realm_of(first).unwrap(), RealmId::PRIMARY);
        assert_eq!(heap.realm_of(next).unwrap(), realm);
    }
    for &symbol in WellKnownSymbol::ALL {
        let Kind::Data { value, .. } = own(
            &heap,
            &mut budget,
            Intrinsic::Symbol,
            Key::String(symbol.key()),
        )
        .kind
        else {
            panic!("missing symbol");
        };
        assert_eq!(value, Value::Symbol(heap.well_known(symbol).unwrap()));
    }
    let first = heap
        .intrinsic_in(RealmId::PRIMARY, Intrinsic::ObjectPrototype)
        .unwrap();
    let next = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    assert!(
        !heap
            .set_prototype(&Local, &mut budget, first, Some(next))
            .unwrap()
    );
    heap.enter_realm(RealmId::PRIMARY).unwrap();
    assert!(
        !heap
            .set_prototype(&Local, &mut budget, next, Some(first))
            .unwrap()
    );
}

/// Fuel exhaustion while staging a secondary realm retracts all new
/// identities and restores the caller's table.
#[test]
fn interrupted_realm_installation() {
    // Refuse before allocation, after admitting the table, and during setup.
    for fuel in [0, Intrinsic::ALL.len() + 1, 2000] {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut tight = Budget::new(&policy);
        let mut heap = ready(initialize(&Local, tight.host_setup().budget())).unwrap();
        let (slots, units) = additional_capacity().unwrap();
        ready(heap.reserve(&Local, tight.host_setup().budget(), slots, units)).unwrap();
        let before = heap.slot_count().unwrap();
        let global = heap.intrinsic(Intrinsic::Global).unwrap();
        // Learn the next realm identity without publishing it.
        let staged = heap
            .batch()
            .append_roots(&Local, tight.host_setup().budget(), NonZeroU32::MIN)
            .unwrap();
        assert_ne!(staged, RealmId::PRIMARY);
        assert!(matches!(
            populate(&Local, &mut tight, heap.batch(), NonZeroU32::MIN),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        assert_eq!(heap.slot_count().unwrap(), before);
        assert!(matches!(heap.enter_realm(staged), Err(Fault::InvalidState)));
        assert_eq!(heap.realm(), RealmId::PRIMARY);
        assert_eq!(heap.intrinsic(Intrinsic::Global).unwrap(), global);
    }
}

/// Built-in aliases preserve identity. Constructors and accessors keep their required attributes.
#[test]
fn original_functions() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let mut lookup = |root, key| own(&heap, &mut budget, root, key);
    let values = object(lookup(Intrinsic::ArrayPrototype, Key::String("values")));
    assert_eq!(
        heap.kind(values).unwrap(),
        ObjectKind::Builtin(Builtin::Array(ArrayMethod::Values))
    );
    assert_eq!(
        values,
        object(lookup(
            Intrinsic::ArrayPrototype,
            Key::Symbol(WellKnownSymbol::Iterator)
        ))
    );
    assert_eq!(
        object(lookup(Intrinsic::Number, Key::String("parseInt"))),
        object(lookup(Intrinsic::Global, Key::String("parseInt")))
    );
    let proto = lookup(Intrinsic::Function, Key::String("prototype"));
    assert!(!proto.configurable);
    assert!(matches!(
        proto.kind,
        Kind::Data {
            writable: false,
            ..
        }
    ));
    assert_eq!(
        heap.kind(object(proto)).unwrap(),
        ObjectKind::Builtin(Builtin::Function(FunctionMethod::Prototype))
    );
    let accessors = lookup(Intrinsic::ObjectPrototype, Key::String("__proto__"));
    assert!(accessors.configurable && !accessors.enumerable);
    assert!(matches!(
        accessors.kind,
        Kind::Accessor {
            get: Some(_),
            set: Some(_)
        }
    ));
    let tag = lookup(
        Intrinsic::IteratorPrototype,
        Key::Symbol(WellKnownSymbol::ToStringTag),
    );
    assert!(matches!(
        tag.kind,
        Kind::Accessor {
            get: Some(_),
            set: Some(_)
        }
    ));
    let constant = lookup(Intrinsic::Symbol, Key::String("iterator"));
    assert!(!constant.configurable && !constant.enumerable);
    let Kind::Data {
        value,
        writable: false,
    } = constant.kind
    else {
        panic!("expected constant")
    };
    assert_eq!(
        value,
        Value::Symbol(heap.well_known(WellKnownSymbol::Iterator).unwrap())
    );
}

/// Wrapper and helper prototypes inherit the iterator methods. Their
/// next and return methods are distinct and only the helper has an own tag.
#[test]
fn iterator_prototypes() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let parent = heap.intrinsic(Intrinsic::IteratorPrototype).unwrap();
    let wrapper = Intrinsic::WrapForValidIteratorPrototype;
    let helper = Intrinsic::IteratorHelperPrototype;
    for root in [wrapper, helper] {
        let prototype = heap.intrinsic(root).unwrap();
        assert_eq!(heap.prototype(prototype).unwrap(), Some(parent));
        for name in ["next", "return"] {
            let descriptor = own(&heap, &mut budget, root, Key::String(name));
            assert!(descriptor.configurable && !descriptor.enumerable);
            assert!(matches!(descriptor.kind, Kind::Data { writable: true, .. }));
            let ObjectKind::Builtin(method) = heap.kind(object(descriptor)).unwrap() else {
                panic!("missing iterator method");
            };
            assert!(!method.is_constructor());
            assert_eq!(method.definition().owner, root);
            assert_eq!(method.definition().length, 0);
        }
    }
    let tag = Key::Symbol(WellKnownSymbol::ToStringTag);
    let tag_key = key(&heap, &mut budget, tag);
    assert!(
        heap.own(
            &Local,
            &mut budget,
            heap.intrinsic(wrapper).unwrap(),
            tag_key
        )
        .unwrap()
        .is_none()
    );
    let descriptor = own(&heap, &mut budget, helper, tag);
    assert!(descriptor.configurable && !descriptor.enumerable);
    let Kind::Data {
        value: Value::String(id),
        writable: false,
    } = descriptor.kind
    else {
        panic!("missing Iterator Helper tag");
    };
    assert_eq!(
        String::from_utf16(heap.string(id).unwrap()).unwrap(),
        "Iterator Helper"
    );
}

/// The abstract typed array constructor is reachable only through the prototype chain.
#[test]
fn typed_arrays() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let abstract_constructor = heap.intrinsic(Intrinsic::TypedArray).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let key = key(&heap, &mut budget, Key::String("TypedArray"));
    assert!(
        heap.own(&Local, &mut budget, global, key)
            .unwrap()
            .is_none()
    );
    let ctor = heap.intrinsic(Intrinsic::Uint8ClampedArray).unwrap();
    assert_eq!(heap.prototype(ctor).unwrap(), Some(abstract_constructor));
    for root in [
        Intrinsic::Uint8ClampedArray,
        Intrinsic::Uint8ClampedArrayPrototype,
    ] {
        let size = own(&heap, &mut budget, root, Key::String("BYTES_PER_ELEMENT"));
        assert!(!size.enumerable && !size.configurable);
        assert!(matches!(
            size.kind,
            Kind::Data {
                value: Value::Number(1.0),
                writable: false
            }
        ));
    }
    let shared = object(own(
        &heap,
        &mut budget,
        Intrinsic::ArrayPrototype,
        Key::String("toString"),
    ));
    assert_eq!(
        object(own(
            &heap,
            &mut budget,
            Intrinsic::TypedArrayPrototype,
            Key::String("toString")
        )),
        shared
    );
}

/// Deleting the global constructor cannot redirect errors or affect a separate realm.
#[test]
fn independent_realms() {
    let policy = Policy::default();
    let mut a = Budget::new(&policy);
    let mut b = Budget::new(&policy);
    let mut one = ready(initialize(&Local, &mut a)).unwrap();
    let two = ready(initialize(&Local, &mut b)).unwrap();
    let key = key(&one, &mut a, Key::String("TypeError"));
    let global = one.intrinsic(Intrinsic::Global).unwrap();
    assert!(one.delete(&Local, &mut a, global, key).unwrap());
    assert!(one.own(&Local, &mut a, global, key).unwrap().is_none());
    let first = ready(guest_error(&Local, &mut a, &mut one, ErrorKind::Type)).unwrap();
    let second = ready(guest_error(&Local, &mut a, &mut one, ErrorKind::Type)).unwrap();
    assert_ne!(first, second);
    let Value::Object(id) = first else {
        panic!("expected an exception object")
    };
    assert_eq!(one.kind(id).unwrap(), ObjectKind::Error);
    assert_eq!(
        one.prototype(id).unwrap(),
        Some(one.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
    assert_eq!(
        object(own(
            &two,
            &mut b,
            Intrinsic::Global,
            Key::String("TypeError")
        )),
        two.intrinsic(Intrinsic::TypeError).unwrap()
    );
}

/// Exhaustion releases newly allocated storage without releasing earlier charges or spent work.
#[test]
fn failed_initialization() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(200));
    let mut budget = Budget::new(&policy);
    budget.charge(&Local, Resource::MemoryBytes, 7).unwrap();
    assert!(matches!(
        ready(initialize(&Local, &mut budget)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 7);
    assert!(budget.used(Resource::Fuel) > 0);
}

/// Instantiation keeps writes local and reserves the same storage as a fresh realm.
#[test]
fn isolated_copies() {
    let pristine = ready(Pristine::new(&Local, &Policy::permissive())).unwrap();
    let policy = Policy::default();
    let mut fresh = Budget::new(&policy);
    let _normal = ready(initialize(&Local, fresh.host_setup().budget())).unwrap();
    let mut a = Budget::new(&policy);
    let mut b = Budget::new(&policy);
    let mut one = ready(pristine.instantiate(&Local, a.host_setup())).unwrap();
    for &resource in Resource::ALL {
        assert_eq!(a.used(resource), fresh.used(resource));
    }
    let global = one.intrinsic(Intrinsic::Global).unwrap();
    let property = key(&one, &mut a, Key::String("JSON"));
    assert!(one.delete(&Local, &mut a, global, property).unwrap());
    let two = ready(pristine.instantiate(&Local, b.host_setup())).unwrap();
    assert!(one.own(&Local, &mut a, global, property).unwrap().is_none());
    assert_eq!(
        object(own(&two, &mut b, Intrinsic::Global, Key::String("JSON"))),
        two.intrinsic(Intrinsic::Json).unwrap()
    );
}

/// A permissive template cannot replace the receiving policy or erase prior work.
#[test]
fn template_quotas() {
    let pristine = ready(Pristine::new(&Local, &Policy::permissive())).unwrap();
    let mut reference = Budget::new(&Policy::default());
    let _heap = ready(pristine.instantiate(&Local, reference.host_setup())).unwrap();
    let bytes = Resource::MemoryBytes;
    let cost = reference.used(bytes);
    let mut policy = Policy::permissive();
    policy.set(bytes, Limit::Finite(cost));
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut exact = Budget::new(&policy);
    exact.charge(&Local, Resource::Fuel, 1).unwrap();
    let _exact_heap = ready(pristine.instantiate(&Local, exact.host_setup())).unwrap();
    assert_eq!(exact.used(Resource::Fuel), 1);
    let mut short = Budget::new(&policy);
    short.charge(&Local, bytes, 1).unwrap();
    assert!(matches!(
        ready(pristine.instantiate(&Local, short.host_setup())),
        Err(Fault::Exhausted(Resource::MemoryBytes))
    ));
    assert_eq!(short.used(bytes), 1);
    assert_eq!(short.used(Resource::Fuel), 0);
}

/// Collection iterators and Set keys initially alias the original method objects.
#[test]
fn collection_aliases() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let mut lookup = |root, key| object(own(&heap, &mut budget, root, key));
    let iterator = Key::Symbol(WellKnownSymbol::Iterator);
    assert_eq!(
        lookup(Intrinsic::MapPrototype, iterator),
        lookup(Intrinsic::MapPrototype, Key::String("entries"))
    );
    let values = lookup(Intrinsic::SetPrototype, Key::String("values"));
    assert_eq!(lookup(Intrinsic::SetPrototype, iterator), values);
    assert_eq!(lookup(Intrinsic::SetPrototype, Key::String("keys")), values);
}

/// Restricted accessors and the initial iterator remain realm originals.
#[test]
fn restricted_functions() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let thrower = heap.intrinsic(Intrinsic::ThrowTypeError).unwrap();
    assert!(!heap.extensible(thrower).unwrap());
    assert_eq!(
        heap.kind(thrower).unwrap(),
        ObjectKind::Builtin(Builtin::Function(FunctionMethod::ThrowTypeError))
    );
    for prop in ["caller", "arguments"] {
        let descriptor = own(
            &heap,
            &mut budget,
            Intrinsic::FunctionPrototype,
            Key::String(prop),
        );
        assert!(descriptor.configurable && !descriptor.enumerable);
        let Kind::Accessor { get, set } = descriptor.kind else {
            panic!("expected restricted accessor")
        };
        assert_eq!(get, Some(thrower));
        assert_eq!(set, get);
    }
    for prop in ["length", "name"] {
        let descriptor = own(
            &heap,
            &mut budget,
            Intrinsic::ThrowTypeError,
            Key::String(prop),
        );
        assert!(!descriptor.configurable && !descriptor.enumerable);
        assert!(matches!(
            descriptor.kind,
            Kind::Data {
                writable: false,
                ..
            }
        ));
    }
    let values = heap.intrinsic(Intrinsic::ArrayValues).unwrap();
    assert_eq!(
        object(own(
            &heap,
            &mut budget,
            Intrinsic::ArrayPrototype,
            Key::String("values")
        )),
        values
    );
    let key = key(&heap, &mut budget, Key::String("values"));
    let prototype = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    assert!(heap.delete(&Local, &mut budget, prototype, key).unwrap());
    assert_eq!(heap.intrinsic(Intrinsic::ArrayValues).unwrap(), values);
}

/// Generator and async function constructors are reached through ordinary,
/// tagged prototypes. Their initial links are read-only and non-enumerable.
#[test]
fn function_intrinsics() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    for (root, tag) in [
        (Intrinsic::GeneratorFunctionPrototype, "GeneratorFunction"),
        (Intrinsic::GeneratorPrototype, "Generator"),
        (Intrinsic::AsyncFunctionPrototype, "AsyncFunction"),
        (
            Intrinsic::AsyncGeneratorFunctionPrototype,
            "AsyncGeneratorFunction",
        ),
        (Intrinsic::AsyncGeneratorPrototype, "AsyncGenerator"),
    ] {
        let id = heap.intrinsic(root).unwrap();
        assert_eq!(heap.kind(id).unwrap(), ObjectKind::Ordinary);
        let name = key(&heap, &mut budget, Key::String(tag));
        assert!(
            heap.own(&Local, &mut budget, global, name)
                .unwrap()
                .is_none()
        );
        let desc = own(
            &heap,
            &mut budget,
            root,
            Key::Symbol(WellKnownSymbol::ToStringTag),
        );
        assert!(desc.configurable && !desc.enumerable);
        let Kind::Data {
            value: Value::String(text),
            writable: false,
        } = desc.kind
        else {
            panic!("expected a read-only tag")
        };
        assert!(
            heap.string(text)
                .unwrap()
                .iter()
                .copied()
                .eq(tag.encode_utf16())
        );
    }
    for (root, name, target) in [
        (
            Intrinsic::GeneratorFunctionPrototype,
            "constructor",
            Intrinsic::GeneratorFunction,
        ),
        (
            Intrinsic::GeneratorFunctionPrototype,
            "prototype",
            Intrinsic::GeneratorPrototype,
        ),
        (
            Intrinsic::GeneratorPrototype,
            "constructor",
            Intrinsic::GeneratorFunctionPrototype,
        ),
        (
            Intrinsic::AsyncFunctionPrototype,
            "constructor",
            Intrinsic::AsyncFunction,
        ),
        (
            Intrinsic::AsyncGeneratorFunctionPrototype,
            "constructor",
            Intrinsic::AsyncGeneratorFunction,
        ),
        (
            Intrinsic::AsyncGeneratorFunctionPrototype,
            "prototype",
            Intrinsic::AsyncGeneratorPrototype,
        ),
        (
            Intrinsic::AsyncGeneratorPrototype,
            "constructor",
            Intrinsic::AsyncGeneratorFunctionPrototype,
        ),
    ] {
        let descriptor = own(&heap, &mut budget, root, Key::String(name));
        assert!(descriptor.configurable);
        assert!(matches!(
            descriptor.kind,
            Kind::Data {
                writable: false,
                ..
            }
        ));
        assert_eq!(object(descriptor), heap.intrinsic(target).unwrap());
    }
    let generator = heap.intrinsic(Intrinsic::AsyncGeneratorPrototype).unwrap();
    assert_eq!(
        heap.prototype(generator).unwrap(),
        Some(heap.intrinsic(Intrinsic::AsyncIteratorPrototype).unwrap())
    );
    for name in ["next", "return", "throw"] {
        let id = object(own(
            &heap,
            &mut budget,
            Intrinsic::AsyncGeneratorPrototype,
            Key::String(name),
        ));
        let ObjectKind::Builtin(Builtin::AsyncFunction(method)) = heap.kind(id).unwrap() else {
            panic!("expected an async generator method")
        };
        let def = Builtin::AsyncFunction(method).definition();
        assert_eq!(def.name, name);
        assert_eq!(def.length, 1);
    }
}

/// Locale is exposed only on Intl. `SuppressedError` inherits both Error
/// chains and starts with a distinct, ordinary prototype.
#[test]
fn locale_and_suppressed_error() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let name = key(&heap, &mut budget, Key::String("Locale"));
    assert!(
        heap.own(&Local, &mut budget, global, name)
            .unwrap()
            .is_none()
    );
    let mut lookup = |root, key| own(&heap, &mut budget, root, key);
    assert_eq!(
        object(lookup(Intrinsic::Intl, Key::String("Locale"))),
        heap.intrinsic(Intrinsic::Locale).unwrap()
    );
    for name in ["firstDayOfWeek", "variants"] {
        let getter = lookup(Intrinsic::LocalePrototype, Key::String(name));
        assert!(!getter.enumerable && getter.configurable);
        assert!(matches!(
            getter.kind,
            Kind::Accessor {
                get: Some(_),
                set: None
            }
        ));
    }
    let constructor = object(lookup(Intrinsic::Global, Key::String("SuppressedError")));
    let prototype = object(lookup(Intrinsic::SuppressedError, Key::String("prototype")));
    assert_eq!(heap.kind(prototype).unwrap(), ObjectKind::Ordinary);
    for (object, parent) in [
        (constructor, Intrinsic::Error),
        (prototype, Intrinsic::ErrorPrototype),
    ] {
        assert_eq!(
            heap.prototype(object).unwrap(),
            Some(heap.intrinsic(parent).unwrap())
        );
    }
}

/// Primitive integer formatting can invoke the original native method
/// even after guest code deletes the writable prototype property.
#[test]
fn original_integer_formatter() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let prototype = heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
    let name = key(&heap, &mut budget, Key::String("toString"));
    let function = object(
        heap.own(&Local, &mut budget, prototype, name)
            .unwrap()
            .unwrap(),
    );
    assert!(heap.delete(&Local, &mut budget, prototype, name).unwrap());
    assert_eq!(heap.intrinsic(Intrinsic::BigIntToString).unwrap(), function);
    assert_eq!(
        heap.kind(function).unwrap(),
        ObjectKind::Builtin(Builtin::BigInt(jillclimb_intrinsic::BigIntMethod::ToString))
    );
}

/// Temporal constructors live only on their namespace. Their ordinary
/// prototypes inherit Object.prototype and have no instance internal slots.
#[test]
fn temporal_namespace() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let ns = own(
        &heap,
        &mut budget,
        Intrinsic::Global,
        Key::String("Temporal"),
    );
    let now = own(&heap, &mut budget, Intrinsic::Temporal, Key::String("Now"));
    for (descriptor, original) in [(ns, Intrinsic::Temporal), (now, Intrinsic::TemporalNow)] {
        assert!(descriptor.configurable && !descriptor.enumerable);
        assert!(matches!(descriptor.kind, Kind::Data { writable: true, .. }));
        assert_eq!(object(descriptor), heap.intrinsic(original).unwrap());
    }
    for (name, constructor, length) in [
        ("Instant", Intrinsic::Instant, 1),
        ("PlainDate", Intrinsic::PlainDate, 3),
        ("PlainTime", Intrinsic::PlainTime, 0),
        ("PlainDateTime", Intrinsic::PlainDateTime, 3),
        ("ZonedDateTime", Intrinsic::ZonedDateTime, 2),
        ("Duration", Intrinsic::Duration, 0),
        ("PlainYearMonth", Intrinsic::PlainYearMonth, 2),
        ("PlainMonthDay", Intrinsic::PlainMonthDay, 2),
    ] {
        let global_key = key(&heap, &mut budget, Key::String(name));
        assert!(
            heap.own(&Local, &mut budget, global, global_key)
                .unwrap()
                .is_none()
        );
        let function = object(own(
            &heap,
            &mut budget,
            Intrinsic::Temporal,
            Key::String(name),
        ));
        assert_eq!(function, heap.intrinsic(constructor).unwrap());
        let ObjectKind::Builtin(builtin) = heap.kind(function).unwrap() else {
            panic!("missing Temporal constructor");
        };
        assert_eq!(builtin.definition().length, length);
        let proto = object(own(
            &heap,
            &mut budget,
            constructor,
            Key::String("prototype"),
        ));
        assert_eq!(heap.kind(proto).unwrap(), ObjectKind::Ordinary);
        assert_eq!(
            heap.prototype(proto).unwrap(),
            Some(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
        );
        let tag = key(
            &heap,
            &mut budget,
            Key::Symbol(WellKnownSymbol::ToStringTag),
        );
        let descriptor = heap.own(&Local, &mut budget, proto, tag).unwrap().unwrap();
        let Kind::Data {
            value: Value::String(id),
            writable: false,
        } = descriptor.kind
        else {
            panic!("invalid Temporal tag");
        };
        assert_eq!(
            String::from_utf16(heap.string(id).unwrap()).unwrap(),
            format!("Temporal.{name}")
        );
    }
}

/// Async-from-sync wrappers inherit the async iterator methods. The
/// original promise resolver survives arbitrary changes to public properties.
#[test]
fn async_iteration() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let wrapper = heap
        .intrinsic(Intrinsic::AsyncFromSyncIteratorPrototype)
        .unwrap();
    let prototype = heap.intrinsic(Intrinsic::AsyncIteratorPrototype).unwrap();
    assert_eq!(heap.prototype(wrapper).unwrap(), Some(prototype));
    for name in ["next", "return", "throw"] {
        let method = object(own(
            &heap,
            &mut budget,
            Intrinsic::AsyncFromSyncIteratorPrototype,
            Key::String(name),
        ));
        let ObjectKind::Builtin(builtin) = heap.kind(method).unwrap() else {
            panic!("expected native method")
        };
        assert_eq!(builtin.definition().length, 0);
        assert!(!builtin.is_constructor());
    }
    let promise = heap.intrinsic(Intrinsic::Promise).unwrap();
    let key = key(&heap, &mut budget, Key::String("resolve"));
    let resolve = object(
        heap.own(&Local, &mut budget, promise, key)
            .unwrap()
            .unwrap(),
    );
    assert!(heap.delete(&Local, &mut budget, promise, key).unwrap());
    assert_eq!(heap.intrinsic(Intrinsic::PromiseResolve).unwrap(), resolve);
}

/// Proxy has no own prototype. The original internal methods and the
/// callback adapter's `Reflect.apply` survive deletion from `Reflect`.
#[test]
fn proxy_methods() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    for method in [ProxyMethod::Constructor, ProxyMethod::Revocable] {
        let builtin = Builtin::Proxy(method);
        let def = builtin.definition();
        let desc = own(&heap, &mut budget, def.owner, def.key);
        assert!(desc.configurable && matches!(desc.kind, Kind::Data { writable: true, .. }));
        let id = object(desc);
        assert_eq!(heap.kind(id).unwrap(), ObjectKind::Builtin(builtin));
        assert_eq!(builtin.is_constructor(), method == ProxyMethod::Constructor);
        assert_eq!(def.length, 2);
        assert!(
            heap.own_units(&Local, &mut budget, id, &b"prototype".map(u16::from))
                .unwrap()
                .is_none()
        );
    }
    let reflect = heap.intrinsic(Intrinsic::Reflect).unwrap();
    let mut count = 0;
    for &builtin in Builtin::ALL {
        if !matches!(builtin, Builtin::Reflect(_)) {
            continue;
        }
        let prop = key(&heap, &mut budget, builtin.definition().key);
        let id = object(
            heap.own(&Local, &mut budget, reflect, prop)
                .unwrap()
                .unwrap(),
        );
        assert!(heap.delete(&Local, &mut budget, reflect, prop).unwrap());
        if builtin == Builtin::Reflect(ReflectMethod::Apply) {
            assert_eq!(builtin.original(), Some(Intrinsic::ReflectApply));
        }
        if let Some(original) = builtin.original() {
            assert_eq!(heap.intrinsic(original).unwrap(), id);
            assert_eq!(heap.kind(id).unwrap(), ObjectKind::Builtin(builtin));
            count += 1;
        }
    }
    assert_eq!(count, 12);
}

/// Atomics is an ordinary, non-callable namespace. Its own symbol tag
/// is configurable but read-only, and the global binding is writable.
#[test]
fn atomics_namespace() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let global = own(
        &heap,
        &mut budget,
        Intrinsic::Global,
        Key::String("Atomics"),
    );
    assert!(global.configurable && !global.enumerable);
    assert!(matches!(global.kind, Kind::Data { writable: true, .. }));
    let id = object(global);
    assert_eq!(id, heap.intrinsic(Intrinsic::Atomics).unwrap());
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Ordinary);
    let tag = own(
        &heap,
        &mut budget,
        Intrinsic::Atomics,
        Key::Symbol(WellKnownSymbol::ToStringTag),
    );
    assert!(tag.configurable && !tag.enumerable);
    let Kind::Data {
        value: Value::String(text),
        writable: false,
    } = tag.kind
    else {
        panic!()
    };
    assert_eq!(heap.string(text).unwrap(), b"Atomics".map(u16::from));
}

/// Both stack prototypes expose their own disposal method by symbol and
/// string with shared identity. Each disposed accessor has only a getter.
#[test]
fn disposable_stacks() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    for (name, constructor, prototype, dispose, symbol) in [
        (
            "DisposableStack",
            Intrinsic::DisposableStack,
            Intrinsic::DisposableStackPrototype,
            "dispose",
            WellKnownSymbol::Dispose,
        ),
        (
            "AsyncDisposableStack",
            Intrinsic::AsyncDisposableStack,
            Intrinsic::AsyncDisposableStackPrototype,
            "disposeAsync",
            WellKnownSymbol::AsyncDispose,
        ),
    ] {
        let mut lookup = |root, key| own(&heap, &mut budget, root, key);
        assert_eq!(
            object(lookup(Intrinsic::Global, Key::String(name))),
            heap.intrinsic(constructor).unwrap()
        );
        let link = lookup(constructor, Key::String("prototype"));
        assert!(
            !link.configurable
                && matches!(
                    link.kind,
                    Kind::Data {
                        writable: false,
                        ..
                    }
                )
        );
        assert_eq!(object(link), heap.intrinsic(prototype).unwrap());
        let alias = lookup(prototype, Key::Symbol(symbol));
        assert!(alias.configurable && matches!(alias.kind, Kind::Data { writable: true, .. }));
        assert_eq!(
            object(alias),
            object(lookup(prototype, Key::String(dispose)))
        );
        let accessor = lookup(prototype, Key::String("disposed"));
        assert!(accessor.configurable && !accessor.enumerable);
        assert!(matches!(
            accessor.kind,
            Kind::Accessor {
                get: Some(_),
                set: None
            }
        ));
        let tag = lookup(prototype, Key::Symbol(WellKnownSymbol::ToStringTag));
        assert!(tag.configurable && !tag.enumerable);
        let Kind::Data {
            value: Value::String(text),
            writable: false,
        } = tag.kind
        else {
            panic!("expected a read-only tag")
        };
        assert!(
            heap.string(text)
                .unwrap()
                .iter()
                .copied()
                .eq(name.encode_utf16())
        );
    }
}

/// Collator lives on Intl. Its prototype is an ordinary object with a
/// configurable, getter-only compare property.
#[test]
fn collator() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let name = key(&heap, &mut budget, Key::String("Collator"));
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    assert!(
        heap.own(&Local, &mut budget, global, name)
            .unwrap()
            .is_none()
    );
    let ctor = object(own(
        &heap,
        &mut budget,
        Intrinsic::Intl,
        Key::String("Collator"),
    ));
    assert_eq!(ctor, heap.intrinsic(Intrinsic::Collator).unwrap());
    let prototype = Intrinsic::CollatorPrototype;
    assert_eq!(
        heap.kind(heap.intrinsic(prototype).unwrap()).unwrap(),
        ObjectKind::Ordinary
    );
    let compare = own(&heap, &mut budget, prototype, Key::String("compare"));
    assert!(compare.configurable && !compare.enumerable);
    let Kind::Accessor {
        get: Some(get),
        set: None,
    } = compare.kind
    else {
        panic!("missing compare getter")
    };
    assert_eq!(
        heap.kind(get).unwrap(),
        ObjectKind::Builtin(Builtin::Collator(CollatorMethod::Compare))
    );
}

/// Intl constructors have namespace bindings and ordinary prototypes.
/// The tags and methods have their specified descriptors and arities.
#[test]
fn intl_service_properties() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(initialize(&Local, &mut budget)).unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    for (name, ctor, proto, length, methods) in [
        (
            "PluralRules",
            Intrinsic::PluralRules,
            Intrinsic::PluralRulesPrototype,
            0,
            &[("select", 1), ("selectRange", 2)][..],
        ),
        (
            "DisplayNames",
            Intrinsic::DisplayNames,
            Intrinsic::DisplayNamesPrototype,
            2,
            &[("of", 1)][..],
        ),
        (
            "DurationFormat",
            Intrinsic::DurationFormat,
            Intrinsic::DurationFormatPrototype,
            0,
            &[("format", 1), ("formatToParts", 1)][..],
        ),
        (
            "ListFormat",
            Intrinsic::ListFormat,
            Intrinsic::ListFormatPrototype,
            0,
            &[("format", 1), ("formatToParts", 1)][..],
        ),
        (
            "RelativeTimeFormat",
            Intrinsic::RelativeTimeFormat,
            Intrinsic::RelativeTimeFormatPrototype,
            0,
            &[("format", 2), ("formatToParts", 2)][..],
        ),
    ] {
        let binding = key(&heap, &mut budget, Key::String(name));
        assert!(
            heap.own(&Local, &mut budget, global, binding)
                .unwrap()
                .is_none()
        );
        let mut lookup = |root, key| own(&heap, &mut budget, root, key);
        let original = heap.intrinsic(ctor).unwrap();
        let prototype = heap.intrinsic(proto).unwrap();
        assert_eq!(object(lookup(Intrinsic::Intl, Key::String(name))), original);
        assert_eq!(object(lookup(ctor, Key::String("prototype"))), prototype);
        assert_eq!(object(lookup(proto, Key::String("constructor"))), original);
        assert_eq!(heap.kind(prototype).unwrap(), ObjectKind::Ordinary);
        let tag = lookup(proto, Key::Symbol(WellKnownSymbol::ToStringTag));
        assert!(tag.configurable && !tag.enumerable);
        let Kind::Data {
            value: Value::String(text),
            writable: false,
        } = tag.kind
        else {
            panic!("expected a read-only Intl tag");
        };
        assert_eq!(
            String::from_utf16(heap.string(text).unwrap()).unwrap(),
            format!("Intl.{name}")
        );
        let mut method = |owner, key, length| {
            let slot = lookup(owner, Key::String(key));
            assert!(slot.configurable && matches!(slot.kind, Kind::Data { writable: true, .. }));
            let ObjectKind::Builtin(builtin) = heap.kind(object(slot)).unwrap() else {
                panic!("expected a built-in function");
            };
            assert_eq!(builtin.definition().length, length);
        };
        method(Intrinsic::Intl, name, length);
        method(ctor, "supportedLocalesOf", 1);
        method(proto, "resolvedOptions", 0);
        for &(key, arity) in methods {
            method(proto, key, arity);
        }
    }
}
