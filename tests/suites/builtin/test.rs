//! Invocation through real native objects installed in a fresh realm.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_bootstrap::initialize;
use jillclimb_builtin::{begin, dispatch, resume};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{
    ArrayMethod, AsyncIteratorMethod, BooleanMethod, Builtin, DateMethod, ErrorMethod,
    FunctionMethod, IntlMethod, Intrinsic, MathMethod, NumberMethod, ObjectMethod, ReflectMethod,
    RegExpMethod, StringMethod, SymbolMethod, UriMethod,
};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Cancelled;

impl jillclimb_policy::Host for Cancelled {
    type Error = core::convert::Infallible;

    fn cancelled(&self) -> bool {
        true
    }
}

/// A stopped realm cannot dispatch even an immediate builtin against a peer.
#[test]
fn builtin_requires_the_heap_payer() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let mut peer = Budget::new(&Policy::default());
    let builtin = Builtin::Function(FunctionMethod::Prototype);
    let call = Call {
        new_target: None,
        receiver: Value::Object(heap.intrinsic(Intrinsic::FunctionPrototype).unwrap()),
        args: &[],
    };
    assert_eq!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)).unwrap(),
        BuiltinStep::Return(Value::Undefined)
    );
    assert!(matches!(budget.check(&Cancelled), Err(Fault::Cancelled)));
    assert!(matches!(
        ready(dispatch(&Local, &mut peer, &mut heap, builtin, call)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert!(matches!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)),
        Err(Fault::Cancelled)
    ));
}

/// Replacing the property and renaming a function cannot change its internal operation.
#[test]
fn captured_json_function() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 4, 32)).unwrap();
    let namespace = heap.intrinsic(Intrinsic::Json).unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "parse").unwrap());
    let Kind::Data {
        value: Value::Object(function),
        ..
    } = heap
        .own(&Local, &mut budget, namespace, key)
        .unwrap()
        .unwrap()
        .kind
    else {
        panic!("missing parse function")
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            namespace,
            key,
            Partial::value(Value::Undefined)
        )
        .unwrap()
    );
    let name = PropertyKey::String(heap.intern_str(&Local, &mut budget, "name").unwrap());
    let other = Value::String(heap.intern_str(&Local, &mut budget, "random").unwrap());
    assert!(
        heap.define(&Local, &mut budget, function, name, Partial::value(other))
            .unwrap()
    );
    let ObjectKind::Builtin(builtin) = heap.kind(function).unwrap() else {
        panic!("lost internal slot")
    };
    let text = Value::String(heap.intern_str(&Local, &mut budget, "[-1,true]").unwrap());
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[text],
    };
    let BuiltinStep::Return(Value::Object(id)) =
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)).unwrap()
    else {
        panic!("parse did not return an object")
    };
    assert_eq!(
        heap.kind(id).unwrap(),
        ObjectKind::Array {
            length: 2,
            writable: true
        }
    );
    assert_eq!(
        heap.prototype(id).unwrap(),
        Some(heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    let construct = Call {
        new_target: Some(function),
        ..call
    };
    assert_eq!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, construct)).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Species getters and the async iterator method return even a primitive receiver.
#[test]
fn species_receiver() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        receiver: Value::Boolean(false),
        new_target: None,
        args: &[],
    };
    for builtin in [
        Builtin::Array(ArrayMethod::Species),
        Builtin::AsyncIterator(AsyncIteratorMethod::AsyncIterator),
    ] {
        assert_eq!(
            ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)).unwrap(),
            BuiltinStep::Return(call.receiver)
        );
    }
}

/// Invalid handles must fail even when an operation ignores an extra argument.
#[test]
fn invalid_argument() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[Value::Object(ObjectId::new(u32::MAX))],
    };
    let builtin = Builtin::Array(ArrayMethod::Species);
    assert!(matches!(
        ready(dispatch(&Local, &mut budget, &mut heap, builtin, call)),
        Err(Fault::InvalidState)
    ));
}

/// Invalid arguments and attempts to construct Math.random must fail before
/// requesting entropy. One missing unit of fuel prevents an ordinary call.
#[test]
fn random_admission_order() {
    let random = Builtin::Math(MathMethod::Random);
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(4));
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&Local, budget.host_setup().budget())).unwrap();
        let construct = Call {
            receiver: Value::Null,
            new_target: Some(heap.intrinsic(Intrinsic::Object).unwrap()),
            args: &[],
        };
        let invalid = Call {
            args: &[Value::Object(ObjectId::new(u32::MAX))],
            ..construct
        };
        assert!(matches!(
            ready(dispatch(&Local, &mut budget, &mut heap, random, invalid)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Fuel), 2);
        assert_eq!(
            ready(dispatch(&Local, &mut budget, &mut heap, random, construct)).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(budget.used(Resource::Fuel), 3);
        let ordinary = Call {
            new_target: None,
            ..construct
        };
        assert!(matches!(
            ready(dispatch(&Local, &mut budget, &mut heap, random, ordinary)),
            Err(Fault::Exhausted(Resource::Fuel))
        ));

        assert_eq!(budget.used(Resource::Fuel), 4);
    }
}

/// Normalization, segmentation and regular expression dispatch use the current realm.
#[test]
fn unicode_methods() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 2)).unwrap();
    let text = heap.intern(&Local, &mut budget, &[0x41, 0x30a]).unwrap();
    let string_call = Call {
        receiver: Value::String(text),
        new_target: None,
        args: &[],
    };
    let normalized = ready(dispatch(
        &Local,
        &mut budget,
        &mut heap,
        Builtin::String(StringMethod::Normalize),
        string_call,
    ))
    .unwrap();
    let BuiltinStep::Return(Value::String(normalized)) = normalized else {
        panic!("normalization failed")
    };
    assert_eq!(heap.string(normalized).unwrap(), [0xc5]);

    let function = heap.intrinsic(Intrinsic::Segmenter).unwrap();
    let construct = Call {
        receiver: Value::Undefined,
        new_target: Some(function),
        args: &[],
    };
    let segmenter = ready(dispatch(
        &Local,
        &mut budget,
        &mut heap,
        Builtin::Intl(IntlMethod::Segmenter),
        construct,
    ))
    .unwrap();
    let BuiltinStep::Return(Value::Object(segmenter)) = segmenter else {
        panic!("no segmenter")
    };
    assert_eq!(
        heap.prototype(segmenter).unwrap(),
        Some(heap.intrinsic(Intrinsic::SegmenterPrototype).unwrap())
    );

    let escape = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::String(text)],
    };
    let escaped = ready(dispatch(
        &Local,
        &mut budget,
        &mut heap,
        Builtin::RegExp(RegExpMethod::Escape),
        escape,
    ))
    .unwrap();
    let BuiltinStep::Return(Value::String(escaped)) = escaped else {
        panic!("escaping failed")
    };
    assert_eq!(
        heap.string(escaped).unwrap(),
        [0x5c, 0x78, 0x34, 0x31, 0x30a]
    );
}

/// The ordinary adapter must not start guest coercion for a register-backed operation.
#[test]
fn replacement_needs_work_registers() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        new_target: None,
        receiver: Value::Object(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap()),
        args: &[],
    };
    for method in [StringMethod::Replace, StringMethod::ReplaceAll] {
        let fuel = budget.used(Resource::Fuel);
        assert!(matches!(
            ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                Builtin::String(method),
                call,
            )),
            Err(Fault::Unsupported)
        ));
        // Only the initial call admission may charge the host.
        assert_eq!(budget.used(Resource::Fuel), fuel + 1);
    }
}

/// URI decoding preserves the full scalar for subsequent String and Object calls.
#[test]
fn string_methods() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 12)).unwrap();
    let encoded = heap
        .intern_str(&Local, &mut budget, "%F0%9F%8C%95")
        .unwrap();
    let decode = Builtin::Uri(UriMethod::DecodeUriComponent);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::String(encoded)],
    };
    let BuiltinStep::Return(text @ Value::String(_)) =
        ready(dispatch(&Local, &mut budget, &mut heap, decode, call)).unwrap()
    else {
        panic!("no decoded string");
    };
    let point = Builtin::String(StringMethod::CodePointAt);
    let at = Call {
        receiver: text,
        new_target: None,
        args: &[],
    };
    assert_eq!(
        ready(dispatch(&Local, &mut budget, &mut heap, point, at)).unwrap(),
        BuiltinStep::Return(Value::Number(127_765.0)),
    );
    let proto = Builtin::Object(ObjectMethod::GetPrototypeOf);
    let get = Call {
        args: &[text],
        ..call
    };
    assert_eq!(
        ready(dispatch(&Local, &mut budget, &mut heap, proto, get)).unwrap(),
        BuiltinStep::Return(Value::Object(
            heap.intrinsic(Intrinsic::StringPrototype).unwrap()
        )),
    );
}

/// Scalar operations use their own internal token and preserve guest exceptions.
#[test]
fn scalar_methods() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Number(-2.0)],
    };
    for (operation, expected) in [
        (
            Builtin::Number(NumberMethod::IsInteger),
            BuiltinStep::Return(Value::Boolean(true)),
        ),
        (
            Builtin::Math(MathMethod::Abs),
            BuiltinStep::Return(Value::Number(2.0)),
        ),
        (
            Builtin::Boolean(BooleanMethod::Constructor),
            BuiltinStep::Return(Value::Boolean(true)),
        ),
        (
            Builtin::Date(DateMethod::GetTime),
            BuiltinStep::Error(ErrorKind::Type),
        ),
        (
            Builtin::Symbol(SymbolMethod::ValueOf),
            BuiltinStep::Error(ErrorKind::Type),
        ),
    ] {
        assert_eq!(
            ready(dispatch(&Local, &mut budget, &mut heap, operation, call)).unwrap(),
            expected
        );
    }
}

/// An explicit frame carries the receiver, forwarded arguments and either
/// guest completion through Function.prototype.call, with fuel checked again.
#[test]
fn forwarded_calls() {
    const FUEL: usize = 4096;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(FUEL));
    let mut budget = Budget::new(&policy);
    let mut heap = ready(initialize(&Local, budget.host_setup().budget())).unwrap();
    let target = heap.intrinsic(Intrinsic::ArrayValues).unwrap();
    let call = Call {
        receiver: Value::Object(target),
        new_target: None,
        args: &[Value::Number(1.0), Value::Boolean(true)],
    };
    let method = Builtin::Function(FunctionMethod::Call);
    let CallStep::Forward {
        callee,
        receiver,
        new_target: None,
        args: Source::Skip(1),
        resume: then,
    } = ready(begin(&Local, &mut budget, &mut heap, method, call)).unwrap()
    else {
        panic!("missing request");
    };
    assert_eq!(callee, target);
    let values = Call {
        receiver,
        new_target: None,
        args: &[],
    };
    let iterator = Builtin::Array(ArrayMethod::Values);
    let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) =
        ready(begin(&Local, &mut budget, &mut heap, iterator, values)).unwrap()
    else {
        panic!("missing iterator");
    };
    assert!(matches!(
        heap.kind(id).unwrap(),
        ObjectKind::ArrayIterator { .. }
    ));
    let value = Value::Object(id);
    for (result, expected) in [
        (Ok(value), BuiltinStep::Return(value)),
        (Err(value), BuiltinStep::Throw(value)),
    ] {
        let CallStep::Complete(done) =
            ready(resume(&Local, &mut budget, &mut heap, then, result)).unwrap()
        else {
            panic!("missing completion");
        };
        assert_eq!(done, expected);
    }
    // A template copy has the same payer and object numbers, not the pending call.
    let mut peer = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
    let spent = budget.used(Resource::Fuel);
    for result in [Ok(value), Err(value)] {
        let wrong = ready(resume(&Local, &mut budget, &mut peer, then, result));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
        assert_eq!(budget.used(Resource::Fuel), spent);
    }
    let bad = Err(Value::Object(ObjectId::new(u32::MAX)));
    assert!(matches!(
        ready(resume(&Local, &mut budget, &mut heap, then, bad)),
        Err(Fault::InvalidState)
    ));
    let left = FUEL - budget.used(Resource::Fuel);
    budget.charge(&Local, Resource::Fuel, left).unwrap();
    assert!(matches!(
        ready(resume(&Local, &mut budget, &mut heap, then, Err(value))),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// An array's successive callbacks reach the VM in order and can finish
/// the native operation early without allocating another guest frame.
#[test]
fn callback_sequence() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 3)).unwrap();
    let text = heap.intern_str(&Local, &mut budget, "abc").unwrap();
    let callback = heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
    let call = Call {
        receiver: Value::String(text),
        new_target: None,
        args: &[Value::Object(callback), Value::Null],
    };
    let builtin = Builtin::Array(ArrayMethod::Some);
    let mut step = ready(begin(&Local, &mut budget, &mut heap, builtin, call)).unwrap();
    for index in [0.0, 1.0] {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: then,
        } = step
        else {
            panic!("missing callback");
        };
        assert_eq!(callee, callback);
        assert_eq!(receiver, Value::Null);
        assert_eq!(args.as_ref().get(1), Some(&Value::Number(index)));
        let result = Ok(Value::Boolean(index > 0.0));
        step = ready(resume(&Local, &mut budget, &mut heap, then, result)).unwrap();
    }
    assert!(matches!(
        step,
        CallStep::Complete(BuiltinStep::Return(Value::Boolean(true)))
    ));
}

/// Interleaved native frames keep their own conversion rules and receiver.
#[test]
fn nested_conversions() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let boxed = Value::Object(heap.intrinsic(Intrinsic::NumberPrototype).unwrap());
    let operation = Builtin::Math(MathMethod::Abs);
    let outer = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[boxed],
    };
    let CallStep::Call {
        receiver,
        resume: math,
        ..
    } = ready(begin(&Local, &mut budget, &mut heap, operation, outer)).unwrap()
    else {
        panic!("missing numeric conversion");
    };
    assert_eq!(receiver, boxed);
    let inner = Call {
        receiver,
        new_target: None,
        args: &[],
    };
    let operation = Builtin::Object(ObjectMethod::ToLocaleString);
    let CallStep::Call {
        receiver,
        resume: object,
        ..
    } = ready(begin(&Local, &mut budget, &mut heap, operation, inner)).unwrap()
    else {
        panic!("missing toString call");
    };
    assert_eq!(receiver, boxed);
    // Fixed and variadic conversions and the nested toString call have
    // separate state. A copy with matching slots cannot spend their fuel.
    let aggregate = Builtin::Math(MathMethod::Max);
    let CallStep::Call { resume: many, .. } =
        ready(begin(&Local, &mut budget, &mut heap, aggregate, outer)).unwrap()
    else {
        panic!("missing variadic conversion");
    };
    let mut peer = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
    let value = Value::Number(-8.0);
    let spent = budget.used(Resource::Fuel);
    for pending in [math, many, object] {
        for result in [Ok(value), Err(value)] {
            let wrong = ready(resume(&Local, &mut budget, &mut peer, pending, result));
            assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
            assert_eq!(budget.used(Resource::Fuel), spent);
        }
    }
    let max = ready(resume(&Local, &mut budget, &mut heap, many, Ok(value))).unwrap();
    assert!(matches!(max, CallStep::Complete(BuiltinStep::Return(v)) if v == value));
    let CallStep::Complete(BuiltinStep::Return(converted)) =
        ready(resume(&Local, &mut budget, &mut heap, object, Ok(value))).unwrap()
    else {
        panic!("missing Object result");
    };
    assert_eq!(converted, value);
    let CallStep::Complete(BuiltinStep::Return(abs)) =
        ready(resume(&Local, &mut budget, &mut heap, math, Ok(converted))).unwrap()
    else {
        panic!("missing Math result");
    };
    assert_eq!(abs, Value::Number(8.0));
}

/// Reflect.get schedules an inherited getter with an explicit receiver
/// and propagates the original exception object unchanged.
#[test]
fn reflect_throw() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let target = Value::Object(heap.intrinsic(Intrinsic::ArrayValues).unwrap());
    let key = heap
        .find(&Local, &mut budget, &b"caller".map(u16::from))
        .unwrap()
        .unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[target, Value::String(key), Value::Null],
    };
    let method = Builtin::Reflect(ReflectMethod::Get);
    let CallStep::Call {
        callee,
        receiver,
        resume: then,
        ..
    } = ready(begin(&Local, &mut budget, &mut heap, method, call)).unwrap()
    else {
        panic!("missing getter");
    };
    assert_eq!(receiver, Value::Null);
    assert_eq!(callee, heap.intrinsic(Intrinsic::ThrowTypeError).unwrap());
    let CallStep::Complete(outcome) =
        ready(resume(&Local, &mut budget, &mut heap, then, Err(target))).unwrap()
    else {
        panic!("missing exception");
    };
    assert_eq!(outcome, BuiltinStep::Throw(target));
}

/// Converting an error through String invokes the inherited error
/// formatter in its own frame and returns that exact string.
#[test]
fn converted_error() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let constructor = Builtin::Error(ErrorMethod::TypeError);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Number(42.0)],
    };
    let BuiltinStep::Return(error) =
        ready(dispatch(&Local, &mut budget, &mut heap, constructor, call)).unwrap()
    else {
        panic!("missing error")
    };
    let method = Builtin::String(StringMethod::Constructor);
    let call = Call {
        args: &[error],
        ..call
    };
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume: then,
    } = ready(begin(&Local, &mut budget, &mut heap, method, call)).unwrap()
    else {
        panic!("missing coercion")
    };
    assert_eq!(receiver, error);
    let ObjectKind::Builtin(format) = heap.kind(callee).unwrap() else {
        panic!("missing formatter")
    };
    let inner = Call {
        receiver,
        new_target: None,
        args: args.as_ref(),
    };
    let BuiltinStep::Return(text @ Value::String(id)) =
        ready(dispatch(&Local, &mut budget, &mut heap, format, inner)).unwrap()
    else {
        panic!("missing text")
    };
    assert_eq!(heap.string(id).unwrap(), &b"TypeError: 42".map(u16::from));
    let CallStep::Complete(result) =
        ready(resume(&Local, &mut budget, &mut heap, then, Ok(text))).unwrap()
    else {
        panic!("conversion still suspended")
    };
    assert_eq!(result, BuiltinStep::Return(text));
}

/// The outer dispatcher owns scratch even before its first poll and
/// throughout validation. Nested Object and Reflect lists unwind in order.
#[test]
fn abandoned_property_lists() {
    for policy in [Policy::default(), Policy::permissive()] {
        for cancel in [false, true] {
            let budget = &mut Budget::new(&policy);
            let heap = &mut ready(initialize(&Local, budget)).unwrap();
            ready(heap.reserve(&Local, budget, 32, 32)).unwrap();
            let target = heap
                .create_object(&Local, budget, ObjectKind::Ordinary, None)
                .unwrap();
            let handler = heap
                .create_object(&Local, budget, ObjectKind::Ordinary, None)
                .unwrap();
            let proxy = heap
                .create_object(
                    &Local,
                    budget,
                    ObjectKind::Proxy {
                        kind: jillclimb_heap::ProxyKind::Object,
                        slots: Some(jillclimb_heap::ProxySlots { target, handler }),
                    },
                    None,
                )
                .unwrap();
            let trap = heap.intrinsic(Intrinsic::Object).unwrap();
            let key = PropertyKey::String(heap.intern_str(&Local, budget, "ownKeys").unwrap());
            let data = jillclimb_property::Descriptor::data(Value::Object(trap));
            assert!(
                heap.define(&Local, budget, handler, key, data.into())
                    .unwrap()
            );
            let getter = jillclimb_property::Descriptor {
                kind: Kind::Accessor {
                    get: Some(trap),
                    set: None,
                },
                ..data
            };
            assert!(
                heap.define(&Local, budget, target, key, getter.into())
                    .unwrap()
            );
            let ordinary = Call {
                receiver: Value::Undefined,
                new_target: None,
                args: &[Value::Object(target)],
            };
            let reflected = Call {
                args: &[Value::Object(proxy)],
                ..ordinary
            };
            let values = Builtin::Object(ObjectMethod::Values);
            let keys = Builtin::Reflect(ReflectMethod::OwnKeys);
            assert!(matches!(
                ready(dispatch(&Local, budget, heap, values, ordinary)),
                Err(Fault::Unsupported)
            ));
            assert!(!heap.has_work());

            let waiting = |step| {
                let CallStep::Call { resume, .. } = step else {
                    panic!("expected a pending call");
                };
                resume
            };
            let before = budget.used(Resource::MemoryBytes);
            let ok = Ok(Value::Null);
            let bad = Value::Object(ObjectId::new(u32::MAX));
            for unpolled in [true, false] {
                let outer = waiting(ready(begin(&Local, budget, heap, values, ordinary)).unwrap());
                assert!(heap.has_work());
                let outer_only = budget.used(Resource::MemoryBytes);
                // A wrong payer cannot abandon the list, even before polling.
                let mut peer = Budget::new(&policy);
                let attempt = resume(&Local, &mut peer, heap, outer, ok);
                if unpolled {
                    drop(attempt);
                } else {
                    assert!(matches!(ready(attempt), Err(Fault::InvalidState)));
                }
                peer.check(&Local).unwrap();
                assert_eq!(peer.used(Resource::Fuel), 0);
                assert!(heap.has_work());
                assert_eq!(budget.used(Resource::MemoryBytes), outer_only);
                let mut inner =
                    waiting(ready(begin(&Local, budget, heap, keys, reflected)).unwrap());
                // Trap result and its length. The first index is suspended.
                for result in [Value::Object(target), Value::Number(2.0)] {
                    inner =
                        waiting(ready(resume(&Local, budget, heap, inner, Ok(result))).unwrap());
                }
                // Only the innermost list can transfer cleanup to a future.
                let fuel = budget.used(Resource::Fuel);
                let stale = resume(&Local, budget, heap, outer, ok);
                if unpolled {
                    drop(stale);
                } else {
                    assert!(matches!(ready(stale), Err(Fault::InvalidState)));
                }
                budget.check(&Local).unwrap();
                assert_eq!(budget.used(Resource::Fuel), fuel);
                if unpolled {
                    drop(resume(&Local, budget, heap, inner, ok));
                } else {
                    assert!(matches!(
                        ready(resume(&Local, budget, heap, inner, Err(bad))),
                        Err(Fault::InvalidState)
                    ));
                }
                // Replaying the popped inner frame cannot poison its parent.
                drop(resume(&Local, budget, heap, inner, ok));
                budget.check(&Local).unwrap();
                assert_eq!(budget.used(Resource::MemoryBytes), outer_only);
                assert!(heap.has_work());
                if unpolled {
                    drop(resume(&Local, budget, heap, outer, ok));
                } else {
                    assert!(matches!(
                        ready(resume(&Local, budget, heap, outer, Ok(bad))),
                        Err(Fault::InvalidState)
                    ));
                }
                assert_eq!(budget.used(Resource::MemoryBytes), before);
                assert!(!heap.has_work());
            }
            let next = waiting(ready(begin(&Local, budget, heap, values, ordinary)).unwrap());
            if cancel {
                assert!(matches!(budget.check(&Cancelled), Err(Fault::Cancelled)));
                assert!(matches!(
                    ready(resume(&Local, budget, heap, next, ok)),
                    Err(Fault::Cancelled)
                ));
            } else if let Limit::Finite(limit) = policy.limit(Resource::Fuel) {
                let charge = limit - budget.used(Resource::Fuel);
                budget.charge(&Local, Resource::Fuel, charge).unwrap();
                assert!(matches!(
                    ready(resume(&Local, budget, heap, next, ok)),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            } else {
                next.abandon(budget, heap).unwrap();
            }
            assert!(!heap.has_work());
            assert_eq!(budget.used(Resource::MemoryBytes), before);
        }
    }
}

/// Equal arity does not make the remaining arguments of nested conversions interchangeable.
#[test]
fn nested_variadic_conversions() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let boxed = Value::Object(heap.intrinsic(Intrinsic::NumberPrototype).unwrap());
    let method = Builtin::Math(MathMethod::Min);
    let outer = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[boxed, Value::Number(7.0), Value::Number(3.0)],
    };
    let inner = Call {
        args: &[boxed, Value::Number(11.0), Value::Number(13.0)],
        ..outer
    };
    let CallStep::Call { resume: first, .. } =
        ready(begin(&Local, &mut budget, &mut heap, method, outer)).unwrap()
    else {
        panic!("missing first conversion")
    };
    let CallStep::Call { resume: second, .. } =
        ready(begin(&Local, &mut budget, &mut heap, method, inner)).unwrap()
    else {
        panic!("missing nested conversion")
    };
    for (next, expected) in [(second, 11.0), (first, 3.0)] {
        let step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            Ok(Value::Number(50.0)),
        ))
        .unwrap();
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            panic!("missing minimum")
        };
        assert_eq!(value, Value::Number(expected));
    }
}

/// Two live argument windows with the same shape are not interchangeable.
/// Growing the stack during the guest call must not invalidate the caller.
#[test]
fn borrowed_minimum_rejoins_its_caller() {
    use jillclimb_frames::{Arguments, Stack};
    use jillclimb_limited_host::Limited;

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let boxed = Value::Object(heap.intrinsic(Intrinsic::NumberPrototype).unwrap());
    let mut stack = Stack::<Limited, ()>::new(&mut budget);
    let first = [boxed, Value::Number(7.0), Value::Number(3.0)];
    let second = [boxed, Value::Number(11.0), Value::Number(13.0)];
    ready(stack.push(&Limited, (), 0, Arguments::Values(&first))).unwrap();
    let view = stack.top().unwrap();
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: view.arguments.values(),
    };
    let CallStep::Call { resume: next, .. } = ready(begin(
        &Local,
        view.budget,
        &mut heap,
        Builtin::Math(MathMethod::Min),
        call,
    ))
    .unwrap() else {
        panic!("missing minimum conversion")
    };
    let next = next.park(view.arguments).unwrap();
    ready(stack.push(&Limited, (), 32, Arguments::Values(&second))).unwrap();
    let view = stack.top().unwrap();
    assert!(next.in_frame(view.arguments).is_none());
    stack.pop().unwrap();
    let view = stack.top().unwrap();
    let original = next.in_frame(view.arguments).unwrap();
    let result = ready(resume(
        &Local,
        view.budget,
        &mut heap,
        original,
        Ok(Value::Number(50.0)),
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(value)) = result else {
        panic!("missing minimum")
    };
    assert_eq!(value, Value::Number(3.0));

    // Replacement reuses the caller's depth and can reuse its storage.
    ready(stack.replace(&Limited, (), 0, Arguments::Values(&second))).unwrap();
    assert!(next.in_frame(stack.top().unwrap().arguments).is_none());
}

/// A copied heap must not consume either unit needed to forward a wrapped result.
#[test]
fn wrapped_iterator_reply_preserves_retry_fuel() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    const FUEL: usize = 4096;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(FUEL));
    let mut budget = Budget::new(&policy);
    let mut heap = ready(initialize(&Local, budget.host_setup().budget())).unwrap();
    let method = heap.intrinsic(Intrinsic::ArrayValues).unwrap();
    let capture = jillclimb_heap::IteratorCapture::Wrapped(Some(method));
    let iterator = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let dead = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let wrapped = heap
        .create_iterator_capture(&Local, &mut budget, iterator, capture)
        .unwrap();
    let call = Call {
        receiver: Value::Object(wrapped),
        new_target: None,
        args: &[],
    };
    let op = Builtin::Iterator(jillclimb_intrinsic::IteratorMethod::WrapNext);
    let CallStep::Call { resume: stale, .. } =
        ready(begin(&Local, &mut budget, &mut heap, op, call)).unwrap()
    else {
        panic!("expected wrapped next")
    };
    // Compact between calls. The live wrapper reuses the earlier object's
    // slot. Only a new call on the relocated wrapper may forward the reply.
    let count = heap.slot_count().unwrap() as usize;
    let mut slots = vec![GcSlot::default(); count];
    let mut gc = Gc::new(&mut slots, [count, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let trace = heap.gc_roots(&mut gc).unwrap();
    gc.index(Space::Heap, wrapped.index()).unwrap();
    while let Some((space, index)) = gc.pop().unwrap() {
        assert!(space == Space::Heap);
        trace.visit(index, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(gc.mapped(Space::Heap, dead.index()).unwrap(), None);
    assert_eq!(
        gc.mapped(Space::Heap, wrapped.index()).unwrap(),
        Some(dead.index())
    );
    let relocated = Call {
        receiver: Value::Object(dead),
        ..call
    };
    let CallStep::Call { resume: next, .. } =
        ready(begin(&Local, &mut budget, &mut heap, op, relocated)).unwrap()
    else {
        panic!("expected relocated wrapper")
    };
    // Trimming without moving local IDs must preserve this suspension.
    ready(heap.collect(&Local, budget.host_setup().budget())).unwrap();
    let mut peer = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
    let excess = FUEL - budget.used(Resource::Fuel) - 2;
    budget.charge(&Local, Resource::Fuel, excess).unwrap();
    let value = relocated.receiver;
    for result in [Ok(value), Err(value)] {
        let old = ready(resume(&Local, &mut budget, &mut heap, stale, result));
        assert!(matches!(old, Err(Fault::InvalidState)), "{old:?}");
        let wrong = ready(resume(&Local, &mut budget, &mut peer, next, result));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    }
    let missing = Value::Object(ObjectId::new(u32::MAX));
    for result in [Ok(missing), Err(missing)] {
        let wrong = ready(resume(&Local, &mut budget, &mut heap, next, result));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    }
    let valid = ready(resume(&Local, &mut budget, &mut heap, next, Ok(value)));
    assert!(
        matches!(valid, Ok(CallStep::Complete(BuiltinStep::Return(v))) if v == value),
        "{valid:?}"
    );
    assert_eq!(budget.used(Resource::Fuel), FUEL);
}

/// Property, tag, prototype and iterable traps must charge only their own call.
/// A rejected peer throw must leave the original trap's exception untouched.
#[test]
fn object_traps_charge_only_the_issuing_heap() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 16, 64)).unwrap();
    let target = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let handler = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: jillclimb_heap::ProxyKind::Object,
                slots: Some(jillclimb_heap::ProxySlots { target, handler }),
            },
            None,
        )
        .unwrap();
    let trap = heap.intrinsic(Intrinsic::Object).unwrap();
    for name in ["get", "getPrototypeOf", "getOwnPropertyDescriptor"] {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
        let data = jillclimb_property::Descriptor::data(Value::Object(trap));
        assert!(
            heap.define(&Local, &mut budget, handler, key, data.into())
                .unwrap()
        );
    }
    let value = Value::Object(proxy);
    let call = Call {
        receiver: value,
        args: &[value, Value::Number(0.0)],
        new_target: None,
    };
    for method in [
        ObjectMethod::GetOwnPropertyDescriptor,
        ObjectMethod::ToString,
        ObjectMethod::GetPrototypeOf,
        ObjectMethod::FromEntries,
    ] {
        let step = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            Builtin::Object(method),
            call,
        ))
        .unwrap();
        let (CallStep::Call { resume: next, .. } | CallStep::Forward { resume: next, .. }) = step
        else {
            panic!("{method:?}: {step:?}")
        };
        let mut peer = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
        let spent = budget.used(Resource::Fuel);
        let refused = ready(resume(&Local, &mut budget, &mut peer, next, Err(value)));
        assert!(
            matches!(refused, Err(Fault::InvalidState)),
            "{method:?}: {refused:?}"
        );
        assert_eq!(budget.used(Resource::Fuel), spent, "{method:?}");
        let valid = ready(resume(&Local, &mut budget, &mut heap, next, Err(value))).unwrap();
        assert!(matches!(valid, CallStep::Complete(BuiltinStep::Throw(v)) if v == value));
    }
}
