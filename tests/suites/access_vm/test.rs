#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_access_vm::{Action, new_array, new_object};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, assert_intrinsic_error, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

fn realm() -> (Budget, Heap<Local>) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(
        &Local,
        &mut budget,
        Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 12,
        24,
    ))
    .unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    for name in [
        Intrinsic::ObjectPrototype,
        Intrinsic::ArrayPrototype,
        Intrinsic::StringPrototype,
        Intrinsic::NumberPrototype,
    ] {
        let proto = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(name, proto).unwrap();
    }
    (budget, heap)
}

fn direct(
    budget: &mut Budget,
    heap: &mut Heap<Local>,
    receiver: Value,
    key: Value,
    action: Action,
) -> BuiltinStep {
    let integers = jillclimb_bigint_store::BigInts::new();
    complete(
        ready(jillclimb_access_vm::begin(
            &Local, budget, heap, &integers, receiver, key, action,
        ))
        .unwrap(),
    )
}

fn result(step: BuiltinStep) -> Value {
    let BuiltinStep::Return(value) = step else {
        panic!("unexpected {step:?}")
    };
    value
}

/// Numeric property names convert to canonical strings. Defining an array
/// index raises its length, and invalid lengths throw even in sloppy mode.
#[test]
fn arrays() {
    let (mut budget, mut heap) = realm();
    let proto = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::RangeErrorPrototype, proto)
        .unwrap();
    let obj = result(ready(new_array(&Local, &mut budget, &mut heap)).unwrap());
    let key = result(direct(
        &mut budget,
        &mut heap,
        obj,
        Value::Number(-0.0),
        Action::ResolveKey,
    ));
    let Value::String(id) = key else { panic!() };
    assert_eq!(heap.string(id).unwrap(), [0x30]);
    let value = Value::Boolean(true);
    assert_eq!(
        result(direct(
            &mut budget,
            &mut heap,
            obj,
            key,
            Action::Define(value)
        )),
        value
    );
    let length = Value::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    let step = direct(
        &mut budget,
        &mut heap,
        obj,
        length,
        Action::Set {
            value: Value::Number(-1.0),
            strict: false,
        },
    );
    assert_intrinsic_error(&heap, step, ErrorKind::Range);
    assert_eq!(
        result(direct(&mut budget, &mut heap, obj, length, Action::Get)),
        Value::Number(1.0)
    );
    assert_eq!(
        result(direct(&mut budget, &mut heap, obj, key, Action::Get)),
        value
    );
}

/// A read-only inherited property rejects strict assignment. Literal
/// definition creates an own data property and bypasses the prototype.
#[test]
fn strict_and_literal() {
    let (mut budget, mut heap) = realm();
    let sym = heap.create_symbol(&Local, &mut budget, None).unwrap();
    let key = Value::Symbol(sym);
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let readonly = Descriptor {
        kind: Kind::Data {
            value: Value::Null,
            writable: false,
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            prototype,
            PropertyKey::Symbol(sym),
            readonly.into()
        )
        .unwrap()
    );
    let obj = result(ready(new_object(&Local, &mut budget, &mut heap)).unwrap());
    let val = Value::Number(7.0);
    for (strict, expected) in [
        (true, BuiltinStep::Error(ErrorKind::Type)),
        (false, BuiltinStep::Return(val)),
    ] {
        assert_eq!(
            direct(
                &mut budget,
                &mut heap,
                obj,
                key,
                Action::Set { value: val, strict }
            ),
            expected
        );
        assert_eq!(
            result(direct(&mut budget, &mut heap, obj, key, Action::Get)),
            Value::Null
        );
    }
    assert_eq!(
        result(direct(
            &mut budget,
            &mut heap,
            obj,
            key,
            Action::Define(val)
        )),
        val
    );
    assert_eq!(
        result(direct(&mut budget, &mut heap, obj, key, Action::Get)),
        val
    );
}

/// Nullish checks precede key conversion. Primitive property access retains
/// lone surrogates, uses original intrinsic prototypes and rejects data writes.
#[test]
fn primitive_references() {
    let (mut budget, mut heap) = realm();
    let obj = result(ready(new_object(&Local, &mut budget, &mut heap)).unwrap());
    for base in [Value::Null, Value::Undefined] {
        assert_eq!(
            direct(
                &mut budget,
                &mut heap,
                base,
                obj,
                Action::Delete { strict: false }
            ),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(
            direct(&mut budget, &mut heap, base, obj, Action::Get),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(
            direct(
                &mut budget,
                &mut heap,
                base,
                obj,
                Action::Set {
                    value: Value::Null,
                    strict: false
                }
            ),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    let text = Value::String(heap.intern(&Local, &mut budget, &[0xd800]).unwrap());
    let key = Value::Number(0.0);
    assert_eq!(
        result(direct(&mut budget, &mut heap, text, key, Action::Get)),
        text
    );
    let proto = Value::Object(heap.intrinsic(Intrinsic::NumberPrototype).unwrap());
    result(direct(
        &mut budget,
        &mut heap,
        proto,
        key,
        Action::Define(text),
    ));
    let receiver = Value::Number(2.0);
    assert_eq!(
        result(direct(&mut budget, &mut heap, receiver, key, Action::Get)),
        text
    );
    assert_eq!(
        direct(
            &mut budget,
            &mut heap,
            receiver,
            key,
            Action::Set {
                value: Value::Null,
                strict: true
            }
        ),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

fn complete(step: jillclimb_call::CallStep<jillclimb_access_vm::Resume>) -> BuiltinStep {
    let jillclimb_call::CallStep::Complete(done) = step else {
        panic!("pending {step:?}");
    };
    done
}

/// A primitive remains the accessor receiver. An object key gets the string
/// hint, may install the property, and may produce a symbol as its key.
#[test]
fn callbacks() {
    use jillclimb_access_vm::{begin, resume};
    use jillclimb_bigint_store::BigInts;
    use jillclimb_call::CallStep;
    use jillclimb_policy::{Fault, Limit, Resource};

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let integers = BigInts::new();
    ready(heap.reserve(&Local, &mut budget, 12, 32)).unwrap();
    let accessor = heap.intrinsic(Intrinsic::Object).unwrap();
    let key = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let hook = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            key,
            hook,
            Descriptor::data(Value::Object(accessor)).into()
        )
        .unwrap()
    );
    let key = Value::Object(key);
    assert_eq!(
        complete(
            ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                &integers,
                Value::Null,
                key,
                Action::Get
            ))
            .unwrap()
        ),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let source = Value::Number(11.0);
    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        &integers,
        source,
        key,
        Action::Get,
    ))
    .unwrap();
    let CallStep::Call {
        receiver,
        callee,
        args,
        resume: get_key,
    } = step
    else {
        panic!("missing conversion")
    };
    assert_eq!(receiver, key);
    assert_eq!(callee, accessor);
    let [Value::String(hint)] = args.as_ref() else {
        panic!("missing hint")
    };
    assert_eq!(heap.string(*hint).unwrap(), b"string".map(u16::from));
    assert_eq!(
        complete(
            ready(resume(
                &Local,
                &mut budget,
                &mut heap,
                &integers,
                get_key,
                Err(source)
            ))
            .unwrap()
        ),
        BuiltinStep::Throw(source)
    );

    let parent = heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
    let descriptor = Descriptor {
        kind: Kind::Accessor {
            get: Some(accessor),
            set: Some(accessor),
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::Symbol(symbol),
            descriptor.into()
        )
        .unwrap()
    );
    let next = heap
        .batch()
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let step = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        &integers,
        get_key,
        Ok(Value::Symbol(symbol)),
    ))
    .unwrap();
    let CallStep::Call {
        receiver,
        args,
        resume: get_value,
        ..
    } = step
    else {
        panic!("missing getter")
    };
    assert_eq!(receiver, source);
    assert!(args.as_ref().is_empty());
    assert!(matches!(heap.kind(next), Err(Fault::InvalidState)));
    assert_eq!(
        complete(
            ready(resume(
                &Local,
                &mut budget,
                &mut heap,
                &integers,
                get_value,
                Ok(key)
            ))
            .unwrap()
        ),
        BuiltinStep::Return(key)
    );

    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        &integers,
        source,
        Value::Symbol(symbol),
        Action::Set {
            value: key,
            strict: true,
        },
    ))
    .unwrap();
    let CallStep::Call {
        receiver,
        args,
        resume: set_value,
        ..
    } = step
    else {
        panic!("missing setter")
    };
    assert_eq!(receiver, source);
    assert_eq!(args.as_ref(), [key]);
    assert!(matches!(heap.kind(next), Err(Fault::InvalidState)));
    for (result, expected) in [
        (Ok(Value::Null), BuiltinStep::Return(key)),
        (Err(key), BuiltinStep::Throw(key)),
    ] {
        assert_eq!(
            complete(
                ready(resume(
                    &Local,
                    &mut budget,
                    &mut heap,
                    &integers,
                    set_value,
                    result
                ))
                .unwrap()
            ),
            expected
        );
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            &integers,
            set_value,
            Err(key)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Integer keys keep all decimal digits, including beyond the exact Number
/// range. Numeric reads of missing properties leave no temporary string.
#[test]
fn integer_keys() {
    use jillclimb_access_vm::begin;
    use jillclimb_bigint_store::BigInts;

    let (mut budget, mut heap) = realm();
    let mut integers = BigInts::new();
    let object = result(ready(new_object(&Local, &mut budget, &mut heap)).unwrap());
    let key =
        Value::BigInt(ready(integers.intern64(&Local, &mut budget, u64::MAX, false)).unwrap());
    let value = Value::Boolean(true);
    for action in [Action::Define(value), Action::Get] {
        assert_eq!(
            complete(
                ready(begin(
                    &Local,
                    &mut budget,
                    &mut heap,
                    &integers,
                    object,
                    key,
                    action
                ))
                .unwrap()
            ),
            BuiltinStep::Return(value)
        );
    }
    let name = heap
        .find(&Local, &mut budget, &b"18446744073709551615".map(u16::from))
        .unwrap()
        .unwrap();
    assert_eq!(
        complete(
            ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                &integers,
                object,
                key,
                Action::ResolveKey
            ))
            .unwrap()
        ),
        BuiltinStep::Return(Value::String(name))
    );
    assert_eq!(
        result(direct(
            &mut budget,
            &mut heap,
            object,
            Value::Number(1234.0),
            Action::Get
        )),
        Value::Undefined
    );
    assert!(
        heap.find_index(&Local, &mut budget, 1234)
            .unwrap()
            .is_none()
    );
}

/// A plain key operation interrupted before publishing the property must
/// leave no newly interned key in the realm.
#[test]
fn interrupted_inline_key() {
    use jillclimb_bigint_store::BigInts;
    use jillclimb_policy::{Fault, Limit, Resource};

    let mut dirty = Vec::new();
    for (action, integer) in [
        (Action::Define(Value::Null), false),
        (
            Action::Set {
                value: Value::Null,
                strict: true,
            },
            false,
        ),
        (Action::Get, true),
        (Action::Define(Value::Null), true),
    ] {
        for fuel in 0..=1024 {
            let (mut budget, mut heap) = realm();
            let object = result(ready(new_object(&Local, &mut budget, &mut heap)).unwrap());
            let mut integers = BigInts::new();
            let key = if integer {
                Value::BigInt(
                    ready(integers.intern64(&Local, &mut budget, 123_456, false)).unwrap(),
                )
            } else {
                Value::Number(123_456.0)
            };
            let mut policy = Policy::permissive();
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let step = ready(jillclimb_access_vm::begin(
                &Local,
                &mut Budget::new(&policy),
                &mut heap,
                &integers,
                object,
                key,
                action,
            ));
            match step {
                Ok(step) => {
                    assert!(matches!(complete(step), BuiltinStep::Return(_)));
                    break;
                }
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    if heap
                        .find_index(&Local, &mut budget, 123_456)
                        .unwrap()
                        .is_some()
                    {
                        dirty.push((action, key, fuel));
                        break;
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
            assert!(fuel < 1024, "no successful operation observed");
        }
    }
    assert!(
        dirty.is_empty(),
        "published keys on interruption at {dirty:?}"
    );
}

/// Assigning an object to Array length performs both numeric conversions.
/// Failed conversion preserves length. A successful write yields the
/// original object, and a pre-existing read-only length prevents both calls.
#[test]
fn observable_length_assignment() {
    use jillclimb_access_vm::{resolved, resume_resolved};
    use jillclimb_call::CallStep;
    use jillclimb_property::{Change, Partial};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 8, 0)).unwrap();
    let source = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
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
    let primitive = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let length = PropertyKey::String(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    let hook = heap.intrinsic(Intrinsic::Object).unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            source,
            primitive,
            Descriptor::data(Value::Object(hook)).into()
        )
        .unwrap()
    );
    let value = Value::Object(source);
    let action = Action::Set {
        value,
        strict: true,
    };
    for (second, final_length) in [(1.0, 0), (2.0, 2)] {
        let mut step = ready(resolved(
            &Local,
            &mut budget,
            &mut heap,
            Value::Object(array),
            length,
            action,
        ))
        .unwrap();
        for returned in [4_294_967_298.0, second] {
            let CallStep::Call {
                callee,
                receiver,
                resume,
                ..
            } = step
            else {
                panic!("expected number conversion, got {step:?}")
            };
            assert_eq!(callee, hook);
            assert_eq!(receiver, value);
            step = ready(resume_resolved(
                &Local,
                &mut budget,
                &mut heap,
                resume,
                Ok(Value::Number(returned)),
            ))
            .unwrap();
        }
        if final_length == 0 {
            assert_intrinsic_error(&heap, complete(step), ErrorKind::Range);
        } else {
            assert_eq!(complete(step), BuiltinStep::Return(value));
        }
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length: final_length,
                writable: true
            }
        );
    }
    let lock = Partial {
        change: Change::Data {
            value: None,
            writable: Some(false),
        },
        ..Partial::default()
    };
    assert!(
        heap.define(&Local, &mut budget, array, length, lock)
            .unwrap()
    );
    let step = ready(resolved(
        &Local,
        &mut budget,
        &mut heap,
        Value::Object(array),
        length,
        action,
    ))
    .unwrap();
    assert_eq!(complete(step), BuiltinStep::Error(ErrorKind::Type));
}

/// Reading from a different base bypasses shadowing properties, while a
/// writable inherited data property is assigned on the receiver only.
#[test]
fn distinct_base_and_receiver() {
    use jillclimb_access_vm::begin;
    use jillclimb_bigint_store::BigInts;

    let (mut budget, mut heap) = realm();
    let mut integers = BigInts::new();
    let base = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let object = Value::Object(base);
    let receiver = result(ready(new_object(&Local, &mut budget, &mut heap)).unwrap());
    let big = ready(integers.intern64(&Local, &mut budget, u64::MAX, false)).unwrap();
    for key in [Value::Number(1234.0), Value::BigInt(big)] {
        let before = Value::Number(8.0);
        let value = Value::Number(19.0);
        for (this, action, expected) in [
            (
                receiver,
                Action::SetFrom {
                    base,
                    value,
                    strict: true,
                },
                value,
            ),
            (object, Action::Get, Value::Undefined),
            (object, Action::Define(before), before),
            (receiver, Action::Get, value),
            (receiver, Action::GetFrom(base), before),
            (
                receiver,
                Action::SetFrom {
                    base,
                    value: Value::Null,
                    strict: true,
                },
                Value::Null,
            ),
            (receiver, Action::Get, Value::Null),
            (object, Action::Get, before),
        ] {
            let step = ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                &integers,
                this,
                key,
                action,
            ))
            .unwrap();
            assert_eq!(complete(step), BuiltinStep::Return(expected));
        }
    }
}

/// Even a nullish receiver may be passed to a getter or setter found on
/// a distinct base. Without a setter it cannot receive a data property.
#[test]
fn nullish_super_receiver() {
    use jillclimb_access_vm::{begin, resume};
    use jillclimb_bigint_store::BigInts;
    use jillclimb_call::CallStep;

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let integers = BigInts::new();
    let callee = heap.intrinsic(Intrinsic::Object).unwrap();
    let base = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    ready(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
    let key = heap.create_symbol(&Local, &mut budget, None).unwrap();
    let value = Value::Symbol(key);
    let get = Action::GetFrom(base);
    let set = Action::SetFrom {
        base,
        value,
        strict: true,
    };
    for (action, expected) in [
        (get, BuiltinStep::Return(Value::Undefined)),
        (set, BuiltinStep::Error(ErrorKind::Type)),
        (
            Action::SetFrom {
                base,
                value,
                strict: false,
            },
            BuiltinStep::Return(value),
        ),
    ] {
        let step = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            &integers,
            Value::Null,
            value,
            action,
        ))
        .unwrap();
        assert_eq!(complete(step), expected);
    }
    let descriptor = Descriptor {
        kind: Kind::Accessor {
            get: Some(callee),
            set: Some(callee),
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            base,
            PropertyKey::Symbol(key),
            descriptor.into()
        )
        .unwrap()
    );
    for (action, this, expected) in [
        (get, Value::Null, Value::Number(7.0)),
        (set, Value::Undefined, value),
    ] {
        let CallStep::Call {
            callee: actual,
            receiver,
            args,
            resume: state,
        } = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            &integers,
            this,
            value,
            action,
        ))
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(actual, callee);
        assert_eq!(receiver, this);
        if matches!(action, Action::GetFrom(_)) {
            assert!(args.as_ref().is_empty());
        } else {
            assert_eq!(args.as_ref(), [value]);
        }
        let step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            &integers,
            state,
            Ok(Value::Number(7.0)),
        ))
        .unwrap();
        assert_eq!(complete(step), BuiltinStep::Return(expected));
    }
}

/// A namespace anywhere along an ordinary prototype chain rejects
/// writes before and after initialization, even to an absent property.
#[test]
fn namespace_set() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let ns = ready(heap.create_namespace(&Local, &mut budget, 0)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 5, 4)).unwrap();
        let name = heap.intern_index(&Local, &mut budget, 1).unwrap();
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
        let derived = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(ns))
            .unwrap();
        for init in [false, true] {
            if init {
                heap.set_export(&Local, &mut budget, cell, Value::Null)
                    .unwrap();
            }
            for receiver in [Value::Object(ns), Value::Object(derived)] {
                for key in [
                    Value::Number(1.0),
                    Value::String(name),
                    Value::Number(12345.0),
                ] {
                    let value = Value::Boolean(true);
                    for strict in [false, true] {
                        let got = direct(
                            &mut budget,
                            &mut heap,
                            receiver,
                            key,
                            Action::Set { value, strict },
                        );
                        if strict {
                            assert!(matches!(got, BuiltinStep::Error(ErrorKind::Type)));
                        } else {
                            assert_eq!(result(got), value);
                        }
                    }
                    let got = direct(&mut budget, &mut heap, receiver, key, Action::Get);
                    if key == Value::Number(12345.0) {
                        assert_eq!(result(got), Value::Undefined);
                    } else if init {
                        assert_eq!(result(got), Value::Null);
                    } else {
                        assert!(matches!(got, BuiltinStep::Error(ErrorKind::Reference)));
                    }
                }
            }
        }
    }
}
