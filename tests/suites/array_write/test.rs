#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_write::{Action, Resume, begin, define, length};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, assert_intrinsic_error, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn write(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    object: ObjectId,
    index: usize,
    action: Action,
) -> Option<CallStep<Resume>> {
    ready(begin(&Local, budget, heap, object, index, action)).unwrap()
}

fn error(step: Option<CallStep<Resume>>) -> ErrorKind {
    let Some(CallStep::Complete(BuiltinStep::Error(kind))) = step else {
        panic!("expected guest error, got {step:?}");
    };
    kind
}

fn data(desc: Option<Descriptor>, configurable: bool) -> Value {
    let desc = desc.unwrap();
    assert_eq!(desc.configurable, configurable);
    assert!(desc.enumerable);
    let Kind::Data {
        value,
        writable: true,
    } = desc.kind
    else {
        panic!("unexpected descriptor {desc:?}")
    };
    value
}

fn fixture(kind: ObjectKind) -> (OwnedHeap<Local>, OwnedBudget, ObjectId) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 16, 48)).unwrap();
    let object = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    (heap, budget, object)
}

/// Only Set observes an inherited setter. Define creates an own property,
/// even over an inherited accessor, and delete reveals the prototype again.
#[test]
fn inherited_setter() {
    let (mut heap, mut budget, parent) = fixture(ObjectKind::Ordinary);
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let callable = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Array(ArrayMethod::Of)),
            None,
        )
        .unwrap();
    let setter = Descriptor {
        configurable: false,
        enumerable: false,
        kind: Kind::Accessor {
            get: None,
            set: Some(callable),
        },
    };
    let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 12).unwrap());
    let length_key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    for k in [key, length_key] {
        assert!(
            heap.define(&Local, &mut budget, parent, k, setter.into())
                .unwrap()
        );
    }
    let check_setter = |step: Option<CallStep<Resume>>, argument: Value| {
        let Some(CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        }) = step
        else {
            panic!("expected inherited setter, got {step:?}");
        };
        assert_eq!(callee, callable);
        assert_eq!(receiver, Value::Object(obj));
        assert_eq!(args.as_ref(), [argument]);
        assert!(resume.accepted::<()>(Value::Boolean(false)).unwrap());
        assert!(resume.accepted::<()>(Value::Null).unwrap());
    };
    let value = Value::Number(2.0);
    check_setter(
        write(&mut heap, &mut budget, obj, 12, Action::Set(value)),
        value,
    );
    check_setter(
        ready(length(&Local, &mut budget, &mut heap, obj, Length::MAX)).unwrap(),
        Value::Number(Length::MAX.number()),
    );
    assert!(write(&mut heap, &mut budget, obj, 12, Action::Delete).is_none());
    assert!(ready(define(&Local, &mut budget, &mut heap, obj, 12, value)).unwrap());
    assert_eq!(
        data(heap.own(&Local, &mut budget, obj, key).unwrap(), true),
        value
    );
    assert!(write(&mut heap, &mut budget, obj, 12, Action::Delete).is_none());
    assert_eq!(
        error(write(&mut heap, &mut budget, parent, 12, Action::Delete)),
        ErrorKind::Type
    );
    heap.prevent_extensions(&Local, &mut budget, obj).unwrap();
    check_setter(
        write(&mut heap, &mut budget, obj, 12, Action::Set(value)),
        value,
    );
    assert!(!ready(define(&Local, &mut budget, &mut heap, obj, 12, value)).unwrap());
}

/// A String's implicit own index cannot be deleted or written. The same
/// inherited index prevents assignment but permits own definition.
#[test]
fn virtual_indices() {
    let (mut heap, mut budget, _) = fixture(ObjectKind::Ordinary);
    let text = heap
        .intern_str(&Local, &mut budget, "0123456789abc")
        .unwrap();
    let string = heap
        .create_object(&Local, &mut budget, ObjectKind::String(text), None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(string))
        .unwrap();
    for i in [1, 11] {
        assert_eq!(
            error(write(&mut heap, &mut budget, string, i, Action::Delete)),
            ErrorKind::Type
        );
        assert!(write(&mut heap, &mut budget, child, i, Action::Delete).is_none());
        assert!(
            !ready(define(
                &Local,
                &mut budget,
                &mut heap,
                string,
                i,
                Value::Null
            ))
            .unwrap()
        );
        for obj in [string, child] {
            let step = write(&mut heap, &mut budget, obj, i, Action::Set(Value::Null));
            assert_eq!(error(step), ErrorKind::Type);
        }
        if i == 11 {
            assert!(heap.find_index(&Local, &mut budget, 11).unwrap().is_none());
        }
        assert!(
            ready(define(
                &Local,
                &mut budget,
                &mut heap,
                child,
                i,
                Value::Null
            ))
            .unwrap()
        );
    }
    assert_eq!(
        error(ready(length(&Local, &mut budget, &mut heap, child, Length::MAX)).unwrap()),
        ErrorKind::Type
    );
}

/// Length writeability precedes range checking and applies only to true
/// Array indices. Larger keys are ordinary properties.
#[test]
fn length_bounds() {
    let kind = ObjectKind::Array {
        length: 100,
        writable: false,
    };
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 16, 48)).unwrap();
    let frozen = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    for len in [Length::new(100).unwrap(), Length::MAX] {
        assert_eq!(
            error(ready(length(&Local, &mut budget, &mut heap, frozen, len)).unwrap()),
            ErrorKind::Type
        );
    }
    for i in [100, 4_294_967_294] {
        let step = write(&mut heap, &mut budget, frozen, i, Action::Set(Value::Null));
        assert_eq!(error(step), ErrorKind::Type);
        assert!(
            !ready(define(
                &Local,
                &mut budget,
                &mut heap,
                frozen,
                i,
                Value::Null
            ))
            .unwrap()
        );
        assert!(
            heap.find_index(&Local, &mut budget, u32::try_from(i).unwrap())
                .unwrap()
                .is_none()
        );
    }
    for i in [99, 4_294_967_295, Length::MAX.get()] {
        assert!(
            ready(define(
                &Local,
                &mut budget,
                &mut heap,
                frozen,
                i,
                Value::Null
            ))
            .unwrap()
        );
    }
    assert_eq!(heap.kind(frozen).unwrap(), kind);
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(
        ready(length(&Local, &mut budget, &mut heap, obj, Length::MAX))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        data(
            heap.own_units(&Local, &mut budget, obj, &b"length".map(u16::from))
                .unwrap(),
            true
        ),
        Value::Number(Length::MAX.number())
    );
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let Some(CallStep::Complete(step)) =
        ready(length(&Local, &mut budget, &mut heap, array, Length::MAX)).unwrap()
    else {
        panic!("expected an abrupt completion")
    };
    assert_intrinsic_error(&heap, step, ErrorKind::Range);
}

/// A failed shrink removes higher indices but stops at the first
/// non-configurable property, even without an interned length key.
#[test]
fn partial_truncation() {
    let (mut heap, mut budget, array) = fixture(ObjectKind::Array {
        length: 0,
        writable: true,
    });
    let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 20).unwrap());
    let mut fixed = Descriptor::data(Value::Null);
    fixed.configurable = false;
    assert!(
        heap.define(&Local, &mut budget, array, key, fixed.into())
            .unwrap()
    );
    assert!(
        ready(define(
            &Local,
            &mut budget,
            &mut heap,
            array,
            25,
            Value::Null
        ))
        .unwrap()
    );
    assert!(matches!(
        heap.batch().set_array_length(&Local, &mut budget, array, 0),
        Err(Fault::InvalidState)
    ));
    let zero = Length::new(0).unwrap();
    let step = ready(length(&Local, &mut budget, &mut heap, array, zero)).unwrap();
    assert_eq!(error(step), ErrorKind::Type);
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 21,
            writable: true
        }
    );
    assert_eq!(
        data(heap.own(&Local, &mut budget, array, key).unwrap(), false),
        Value::Null
    );
    assert!(
        heap.own_units(&Local, &mut budget, array, &b"25".map(u16::from))
            .unwrap()
            .is_none()
    );
    assert!(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Exhaustion at every fuel boundary of a sparse extension publishes
/// neither the new name nor its property. Both presets allow a clean retry.
#[test]
fn atomic_extension() {
    let initial = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (source, mut inspect, array) = fixture(initial);
        let mut success = false;
        for fuel in 0..256 {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut limited = Budget::new(&policy);
            let mut heap = ready(source.duplicate(&Local, limited.host_setup().budget())).unwrap();
            let result = ready(begin(
                &Local,
                &mut limited,
                &mut heap,
                array,
                12_345,
                Action::Set(Value::Null),
            ));
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(heap.kind(array).unwrap(), initial);
                    assert!(
                        heap.find_index(&Local, &mut inspect, 12_345)
                            .unwrap()
                            .is_none()
                    );
                }
                Ok(None) => {
                    assert_eq!(limited.used(Resource::Fuel), fuel);
                    assert_eq!(
                        heap.kind(array).unwrap(),
                        ObjectKind::Array {
                            length: 12_346,
                            writable: true
                        }
                    );
                    assert_eq!(
                        data(
                            heap.own_units(&Local, &mut inspect, array, &b"12345".map(u16::from))
                                .unwrap(),
                            true
                        ),
                        Value::Null
                    );
                    success = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(success);
    }
}

fn proxy(heap: &mut Heap<Local>, budget: &mut Budget) -> ObjectId {
    use jillclimb_heap::{ProxyKind, ProxySlots};
    let target = heap
        .intrinsic(jillclimb_intrinsic::Intrinsic::ObjectPrototype)
        .unwrap();
    ready(heap.reserve(&Local, budget, 3, 0)).unwrap();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target,
            handler: target,
        }),
    };
    heap.create_object(&Local, budget, kind, None).unwrap()
}

/// Only sets through an inherited proxy pass a separate receiver.
/// Delete and define consult own properties. Trap rejection is abrupt.
#[test]
fn inherited_proxy() {
    use jillclimb_intrinsic::Intrinsic;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let parent = proxy(&mut heap, &mut budget);
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let index = 123_456;
    let value = Value::Number(8.0);
    let length_name = heap
        .find(&Local, &mut budget, &b"length".map(u16::from))
        .unwrap()
        .unwrap();
    let index_step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        child,
        index,
        Action::Set(value),
    ))
    .unwrap();
    let size = Length::new(8).unwrap();
    let length_step = ready(length(&Local, &mut budget, &mut heap, child, size)).unwrap();
    for (step, key) in [
        (index_step, Value::Number(123_456.0)),
        (length_step, Value::String(length_name)),
    ] {
        let Some(CallStep::Call {
            callee,
            args,
            resume,
            ..
        }) = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectSet).unwrap());
        assert_eq!(
            args.as_ref(),
            [Value::Object(parent), key, value, Value::Object(child)]
        );
        for accepted in [false, true] {
            assert_eq!(
                resume.accepted::<()>(Value::Boolean(accepted)).unwrap(),
                accepted
            );
        }
        assert!(matches!(
            resume.accepted::<()>(value),
            Err(Fault::InvalidState)
        ));
    }
    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        parent,
        index,
        Action::Delete,
    ))
    .unwrap();
    let Some(CallStep::Call { callee, args, .. }) = step else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(
        callee,
        heap.intrinsic(Intrinsic::ReflectDeleteProperty).unwrap()
    );
    assert_eq!(
        args.as_ref(),
        [Value::Object(parent), Value::Number(123_456.0)]
    );
    assert!(
        heap.find_index(&Local, &mut budget, u32::try_from(index).unwrap())
            .unwrap()
            .is_none()
    );
    for action in [
        Action::Delete,
        Action::Define(value),
        Action::Set(Value::Null),
        Action::Delete,
    ] {
        assert!(
            ready(begin(&Local, &mut budget, &mut heap, child, index, action))
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(size_of::<jillclimb_array_write::Resume>(), 1);
}

/// A fuel stop during a proxy definition publishes neither the new
/// name nor any descriptor fields. At success all attributes are own.
#[test]
fn atomic_definition_request() {
    use jillclimb_call::Arguments;
    use jillclimb_intrinsic::Intrinsic;

    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let object = proxy(&mut heap, &mut budget);
    let before = heap.slot_count().unwrap();
    let index = 999_999;
    let value = Value::Number(42.0);
    for fuel in 0..8192 {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut trial = Budget::new(&policy);
        let mut heap = ready(heap.duplicate(&Local, trial.host_setup().budget())).unwrap();
        let result = ready(begin(
            &Local,
            &mut trial,
            &mut heap,
            object,
            index,
            Action::Define(value),
        ));
        match result {
            Err(Fault::Exhausted(Resource::Fuel)) => {
                assert_eq!(heap.slot_count().unwrap(), before);
                assert!(
                    heap.find_index(&Local, &mut budget, u32::try_from(index).unwrap())
                        .unwrap()
                        .is_none()
                );
            }
            Ok(Some(CallStep::Call {
                callee,
                args: Arguments::Three([parent, Value::String(name), Value::Object(desc)]),
                resume,
                ..
            })) => {
                assert_eq!(
                    callee,
                    heap.intrinsic(Intrinsic::ReflectDefineProperty).unwrap()
                );
                assert_eq!(parent, Value::Object(object));
                assert_eq!(heap.string(name).unwrap(), b"999999".map(u16::from));
                assert_eq!(heap.prototype(desc).unwrap(), None);
                for attr in ["value", "configurable", "writable", "enumerable"] {
                    let expected = if attr == "value" {
                        value
                    } else {
                        Value::Boolean(true)
                    };
                    let attr: Vec<_> = attr.encode_utf16().collect();
                    assert_eq!(
                        data(
                            heap.own_units(&Local, &mut budget, desc, &attr).unwrap(),
                            true
                        ),
                        expected
                    );
                }
                assert!(!resume.accepted::<()>(Value::Boolean(false)).unwrap());
                return;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    panic!("no successful definition");
}

/// An inherited namespace rejects both missing indices and length writes.
/// Creating an own index directly still succeeds on an ordinary receiver.
#[test]
fn inherited_namespace_set() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let parent = ready(heap.create_namespace(&Local, &mut budget, 0)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
        let child = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
            .unwrap();
        let index = 12_345;
        for obj in [parent, child] {
            let step = write(&mut heap, &mut budget, obj, index, Action::Set(Value::Null));
            assert_eq!(error(step), ErrorKind::Type);
            assert_eq!(
                error(ready(length(&Local, &mut budget, &mut heap, obj, Length::MAX)).unwrap()),
                ErrorKind::Type
            );
        }
        assert!(
            ready(define(
                &Local,
                &mut budget,
                &mut heap,
                child,
                index,
                Value::Null
            ))
            .unwrap()
        );
    }
}

/// A descriptor request can grow both host buffers from exact extents.
/// Neither an existing name nor a newly staged name blocks that growth.
#[test]
fn definition_grows_before_staging() {
    use jillclimb_heap::{ProxyKind, ProxySlots};
    use jillclimb_intrinsic::{Intrinsic, ReflectMethod, WellKnownSymbol};

    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    for policy in [Policy::default(), Policy::permissive()] {
        for stored in [false, true] {
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&Local, &mut budget, roots + 4, 6)).unwrap();
            heap.initialize_roots(&Local, &mut budget).unwrap();
            let kind = ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::DefineProperty));
            let method = heap.create_object(&Local, &mut budget, kind, None).unwrap();
            heap.install_intrinsic(Intrinsic::ReflectDefineProperty, method)
                .unwrap();
            let target = heap
                .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            let kind = ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target,
                    handler: target,
                }),
            };
            let object = heap.create_object(&Local, &mut budget, kind, None).unwrap();
            if stored {
                heap.intern_str(&Local, &mut budget, "999999").unwrap();
            }
            let memory = budget.used(Resource::MemoryBytes);
            let result = ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                object,
                999_999,
                Action::Define(Value::Null),
            ));
            assert!(
                matches!(result,Ok(Some(CallStep::Call{callee,..})) if callee==method),
                "{result:?}"
            );
            assert!(budget.used(Resource::MemoryBytes) > memory);
        }
    }
}

/// A fresh payer cannot request a proxy trap on a stopped heap or spend
/// another account's fuel attempting ordinary indexed writes.
#[test]
fn foreign_payer_cannot_request_proxy_delete() {
    let mut owner = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut owner)).unwrap();
    let object = proxy(&mut heap, &mut owner);
    let target = heap
        .intrinsic(jillclimb_intrinsic::Intrinsic::ObjectPrototype)
        .unwrap();
    assert!(owner.charge(&Local, Resource::Fuel, usize::MAX).is_err());
    let mut other = Budget::new(&Policy::default());
    let deletion = ready(begin(
        &Local,
        &mut other,
        &mut heap,
        object,
        0,
        Action::Delete,
    ));
    assert!(matches!(deletion, Err(Fault::InvalidState)), "{deletion:?}");
    assert!(matches!(
        ready(define(
            &Local,
            &mut other,
            &mut heap,
            target,
            0,
            Value::Null
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(length(
            &Local,
            &mut other,
            &mut heap,
            target,
            Length::new(1).unwrap()
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), 0);
}
