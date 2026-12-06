#![forbid(unsafe_code)]
#![cfg(test)]

use array_builtin::{Resume, begin, resume};
use bootstrap::initialize;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("pending call {step:?}")
    };
    result
}

fn run(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    method: ArrayMethod,
    receiver: Value,
    args: &[Value],
) -> BuiltinStep {
    complete(
        ready(begin(
            &Local,
            budget,
            heap,
            method,
            Call {
                receiver,
                args,
                new_target: None,
            },
        ))
        .unwrap(),
    )
}

fn object(step: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = step else {
        panic!("unexpected {step:?}")
    };
    id
}

/// Only a sole primitive Number specifies a sparse length. Array.of
/// always creates dense properties, even for the same Number.
#[test]
fn construct() {
    use ArrayMethod::{Constructor, IsArray, Of, Species};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let ctor = Value::Object(heap.intrinsic(Intrinsic::Array).unwrap());
    for n in [f64::INFINITY, f64::NAN, 2.5, -1.0, 4_294_967_296.0] {
        assert_eq!(
            run(
                &mut heap,
                &mut budget,
                Constructor,
                ctor,
                &[Value::Number(n)]
            ),
            BuiltinStep::Error(ErrorKind::Range)
        );
    }
    for (n, length) in [(-0.0, 0), (4_294_967_295.0, u32::MAX)] {
        let array = object(run(
            &mut heap,
            &mut budget,
            Constructor,
            ctor,
            &[Value::Number(n)],
        ));
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length,
                writable: true
            }
        );
        assert_eq!(
            ready(array_like::element(
                &Local,
                &mut budget,
                &mut heap,
                array,
                0
            ))
            .unwrap(),
            None
        );
    }
    for (method, value) in [(Constructor, Value::Null), (Of, Value::Number(7.0))] {
        let array = object(run(&mut heap, &mut budget, method, ctor, &[value]));
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length: 1,
                writable: true
            }
        );
        assert_eq!(
            ready(array_like::element(
                &Local,
                &mut budget,
                &mut heap,
                array,
                0
            ))
            .unwrap(),
            Some(value)
        );
        assert_eq!(
            run(
                &mut heap,
                &mut budget,
                IsArray,
                ctor,
                &[Value::Object(array)]
            ),
            BuiltinStep::Return(Value::Boolean(true))
        );
    }
    assert_eq!(
        run(&mut heap, &mut budget, Species, Value::Null, &[]),
        BuiltinStep::Return(Value::Null)
    );
    assert_eq!(
        run(&mut heap, &mut budget, IsArray, ctor, &[ctor]),
        BuiltinStep::Return(Value::Boolean(false))
    );
}

/// Searches distinguish absence from undefined, skip NaN only under
/// strict equality, and use the specified boundaries for negative indices.
#[test]
fn searches() {
    use ArrayMethod::{At, Includes, IndexOf, LastIndexOf};
    use Value::{Boolean as B, Number as N, Undefined as U};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let nan = N(f64::NAN);
    let array = object(run(
        &mut heap,
        &mut budget,
        ArrayMethod::Of,
        U,
        &[N(0.0), U, nan, N(-0.0)],
    ));
    let index = heap.find_index(&Local, &mut budget, 1).unwrap().unwrap();
    assert!(
        heap.delete(&Local, &mut budget, array, PropertyKey::String(index))
            .unwrap()
    );
    for (method, args, expected) in [
        (Includes, vec![U], B(true)),
        (IndexOf, vec![U], N(-1.0)),
        (LastIndexOf, vec![U], N(-1.0)),
        (Includes, vec![nan], B(true)),
        (IndexOf, vec![nan], N(-1.0)),
        (At, vec![N(-1.75)], N(-0.0)),
        (At, vec![N(f64::INFINITY)], U),
        (IndexOf, vec![N(-0.0), N(f64::NEG_INFINITY)], N(0.0)),
        (LastIndexOf, vec![N(0.0)], N(3.0)),
        (LastIndexOf, vec![N(0.0), U], N(0.0)),
        (IndexOf, vec![N(0.0), N(-3.0)], N(3.0)),
        (LastIndexOf, vec![N(0.0), N(-5.0)], N(-1.0)),
    ] {
        let BuiltinStep::Return(value) =
            run(&mut heap, &mut budget, method, Value::Object(array), &args)
        else {
            panic!()
        };
        assert!(
            value.same_value(expected),
            "{method:?}: {args:?} -> {value:?}"
        );
    }
    let symbol = Value::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let empty = Value::Object(object(run(&mut heap, &mut budget, ArrayMethod::Of, U, &[])));
    assert_eq!(
        run(&mut heap, &mut budget, Includes, empty, &[U, symbol]),
        BuiltinStep::Return(B(false))
    );
    assert_eq!(
        run(&mut heap, &mut budget, At, empty, &[symbol]),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Conversion follows the length getter. Indexed getters run on the
/// original receiver, and later reads see newly added properties.
#[test]
fn effects() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 16, 16)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let from = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let hook = heap.intrinsic(Intrinsic::Object).unwrap();
    let getter = Descriptor {
        kind: Kind::Accessor {
            get: Some(hook),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    let length = PropertyKey::String(
        heap.find(&Local, &mut budget, &b"length".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    let zero = PropertyKey::String(heap.intern_index(&Local, &mut budget, 0).unwrap());
    let primitive = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    for key in [length, zero] {
        assert!(
            heap.define(&Local, &mut budget, object, key, getter.into())
                .unwrap()
        );
    }
    assert!(
        heap.define(
            &Local,
            &mut budget,
            from,
            primitive,
            Descriptor::data(Value::Object(hook)).into()
        )
        .unwrap()
    );
    let args = [Value::Boolean(true), Value::Object(from)];
    let call = Call {
        receiver: Value::Object(object),
        args: &args,
        new_target: None,
    };
    let mut step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        ArrayMethod::IndexOf,
        call,
    ))
    .unwrap();
    for (expected, result) in [
        (object, Value::Number(2.0)),
        (from, Value::Number(0.0)),
        (object, Value::Null),
    ] {
        let CallStep::Call {
            callee,
            receiver,
            resume: next,
            ..
        } = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, hook);
        assert_eq!(receiver, Value::Object(expected));
        if result == Value::Null {
            let one = PropertyKey::String(heap.intern_index(&Local, &mut budget, 1).unwrap());
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    object,
                    one,
                    Descriptor::data(args[0]).into()
                )
                .unwrap()
            );
            assert_eq!(
                complete(
                    ready(resume(
                        &Local,
                        &mut budget,
                        &mut heap,
                        next,
                        call,
                        Err(Value::Null)
                    ))
                    .unwrap()
                ),
                BuiltinStep::Throw(Value::Null)
            );
        }
        step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            call,
            Ok(result),
        ))
        .unwrap();
    }
    assert_eq!(complete(step), BuiltinStep::Return(Value::Number(1.0)));
}

/// Searching a huge sparse range consumes fuel and never installs
/// interned names for absent properties.
#[test]
fn sparse_search_is_metered() {
    let mut heap = Heap::new();
    let mut inspection = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut inspection, 1, 0)).unwrap();
    let array = heap
        .create_object(
            &Local,
            &mut inspection,
            ObjectKind::Array {
                length: u32::MAX,
                writable: true,
            },
            None,
        )
        .unwrap();
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1000));
    let call = Call {
        receiver: Value::Object(array),
        args: &[Value::Null],
        new_target: None,
    };
    assert!(matches!(
        ready(begin(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            ArrayMethod::IndexOf,
            call
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(
        heap.find_index(&Local, &mut inspection, 123)
            .unwrap()
            .is_none()
    );
    assert_eq!(heap.slot_count().unwrap(), 1);
}

/// Unobserved primitive receivers stay virtual even for a nonempty
/// sparse scan. Repetition cannot exhaust storage with private boxes.
#[test]
fn primitive_searches_release_private_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 2, 4)).unwrap();
        let text = Value::String(heap.intern_str(&Local, &mut budget, "ABCD").unwrap());
        let before = heap.slot_count().unwrap();
        for value in [text, Value::Number(42.0)] {
            for _ in 0..8 {
                for method in [
                    ArrayMethod::At,
                    ArrayMethod::Includes,
                    ArrayMethod::IndexOf,
                    ArrayMethod::LastIndexOf,
                ] {
                    let result = run(&mut heap, &mut budget, method, value, &[]);
                    assert!(matches!(result, BuiltinStep::Return(_)));
                }
                assert_eq!(heap.slot_count().unwrap(), before);
            }
        }
    }
}
