#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{BigIntMethod, Builtin, Intrinsic, StringMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_string_replace::Method;
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        Self {
            budget: Budget::new(policy),
            heap: Heap::new(),
        }
    }

    fn string(&mut self, text: &[u16]) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(self.heap.intern(&Local, &mut self.budget, text).unwrap())
    }

    fn callback(&mut self, method: StringMethod) -> ObjectId {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        self.heap
            .create_object(
                &Local,
                &mut self.budget,
                ObjectKind::Builtin(Builtin::String(method)),
                None,
            )
            .unwrap()
    }

    fn call(&mut self, method: StringMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        ready(jillclimb_string_replace::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Method::select(method).unwrap(),
            Call {
                receiver,
                args,
                new_target: None,
            },
        ))
        .unwrap()
    }

    fn text(&self, step: BuiltinStep) -> &[u16] {
        let BuiltinStep::Return(Value::String(id)) = step else {
            panic!("{step:?}")
        };
        self.heap.string(id).unwrap()
    }
}

/// The template sees each match in the original string. Matches never overlap
/// and replacement text is never searched or substituted again.
#[test]
fn substitution() {
    let mut r = Realm::new(&Policy::default());
    for (s, n, t, one, all) in [
        (
            "aba",
            "a",
            "($\u{60}|$&|$')",
            "(|a|ba)ba",
            "(|a|ba)b(ab|a|)",
        ),
        ("aaaaa", "aa", "a", "aaaa", "aaa"),
        ("aa", "a", "$1$<x>$$", "$1$<x>$a", "$1$<x>$$1$<x>$"),
        ("xy", "", "!", "!xy", "!x!y!"),
        ("", "", "$&?", "?", "?"),
        ("", "x", "y", "", ""),
    ] {
        let receiver = r.string(&s.encode_utf16().collect::<Vec<_>>());
        let needle = r.string(&n.encode_utf16().collect::<Vec<_>>());
        let template = r.string(&t.encode_utf16().collect::<Vec<_>>());
        for (method, expected) in [
            (StringMethod::Replace, one),
            (StringMethod::ReplaceAll, all),
        ] {
            let result = r.call(method, receiver, &[needle, template]);
            assert_eq!(r.text(result), expected.encode_utf16().collect::<Vec<_>>());
        }
    }
}

/// Empty needles advance one code unit, including inside a surrogate pair.
#[test]
fn empty_needle() {
    let mut r = Realm::new(&Policy::default());
    let receiver = r.string(&[0xd800, 0xdc00]);
    let needle = r.string(&[]);
    let template = r.string(&[0xdfff]);
    let result = r.call(StringMethod::ReplaceAll, receiver, &[needle, template]);
    assert_eq!(r.text(result), [0xdfff, 0xd800, 0xdfff, 0xdc00, 0xdfff]);
}

/// Replacement coercion precedes search. A callable is never invoked if
/// there are no matches, and a non-callable Symbol cannot become a string.
#[test]
fn coercion() {
    let mut r = Realm::new(&Policy::default());
    ready(r.heap.reserve(&Local, &mut r.budget, 2, 0)).unwrap();
    let sym = Value::Symbol(r.heap.create_symbol(&Local, &mut r.budget, None).unwrap());
    let method = StringMethod::Replace;
    let callback = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::String(method)),
            None,
        )
        .unwrap();
    let input = Value::Number(-0.0);
    let absent = Value::Boolean(false);
    assert_eq!(
        r.call(method, input, &[absent, sym]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(
        r.call(method, Value::Null, &[absent]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let result = r.call(method, input, &[absent, Value::Object(callback)]);
    assert_eq!(r.text(result), [48]);
    let result = r.call(method, input, &[Value::Number(0.0)]);
    assert_eq!(String::from_utf16(r.text(result)).unwrap(), "undefined");
}

/// Primitive dispatch rejects Symbols and defers both object hooks and
/// matched callbacks. A missing match returns the original string.
#[test]
fn immediate_dispatch() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let input = r.string(&[0xdc00]);
        let other = r.string(&[0xd800]);
        let callable = Value::Object(r.callback(StringMethod::Constructor));
        ready(r.heap.reserve(&Local, &mut r.budget, 1, 0)).unwrap();
        let symbol = Value::Symbol(r.heap.create_symbol(&Local, &mut r.budget, None).unwrap());
        let slots = r.heap.slot_count().unwrap();
        let memory = r.budget.used(Resource::MemoryBytes);
        let mut dispatch = |method, receiver, needle| {
            ready(jillclimb_string_replace::call(
                &Local,
                &mut r.budget,
                &mut r.heap,
                Method::select(method).unwrap(),
                Call {
                    receiver,
                    args: &[needle, callable],
                    new_target: None,
                },
            ))
        };
        assert!(Method::select(StringMethod::Match).is_none());
        for method in [StringMethod::Replace, StringMethod::ReplaceAll] {
            for (receiver, needle) in [(symbol, input), (input, symbol)] {
                assert_eq!(
                    dispatch(method, receiver, needle).unwrap(),
                    BuiltinStep::Error(ErrorKind::Type)
                );
            }
            for needle in [callable, input] {
                assert!(matches!(
                    dispatch(method, input, needle),
                    Err(Fault::Unsupported)
                ));
            }
            assert_eq!(
                dispatch(method, input, other).unwrap(),
                BuiltinStep::Return(input)
            );
        }
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
    }
}

/// Fuel and memory limits are terminal even during output construction.
#[test]
fn resource_bounds() {
    let input = Value::Boolean(true);
    let args = [input, Value::Boolean(false)];
    let invoke = |r: &mut Realm| {
        ready(jillclimb_string_replace::call(
            &Local,
            &mut r.budget,
            &mut r.heap,
            Method::select(StringMethod::Replace).unwrap(),
            Call {
                receiver: input,
                args: &args,
                new_target: None,
            },
        ))
    };
    let mut full = Realm::new(&Policy::permissive());
    let result = invoke(&mut full).unwrap();
    assert_eq!(String::from_utf16(full.text(result)).unwrap(), "false");
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        let used = full.budget.used(resource);
        for max in [0, used - 1, used] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(max));
            let mut limited = Realm::new(&policy);
            let result = invoke(&mut limited);
            if max == used {
                result.unwrap();
            } else {
                assert!(matches!(result,Err(Fault::Exhausted(kind)) if kind==resource));
                assert!(matches!(
                    limited.heap.string(jillclimb_value::StringId::new(0)),
                    Err(Fault::InvalidState)
                ));
            }
        }
    }
}

/// An empty search triggers one callback at each code-unit boundary.
/// Returned strings are inserted literally, including dollar references.
#[test]
fn empty_search_callbacks() {
    let mut r = Realm::new(&Policy::default());
    let subject = r.string(&[0xd800, 0xdc00]);
    let needle = r.string(&[]);
    let literal = r.string(&[36, 38]);
    let method = StringMethod::ReplaceAll;
    let callback = r.callback(method);
    let args = [needle, Value::Object(callback)];
    let call = Call {
        receiver: subject,
        new_target: None,
        args: &args,
    };
    let mut step = ready(jillclimb_string_replace::begin(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Method::select(method).unwrap(),
        call,
    ))
    .unwrap();
    let WorkStep::Prepare { slots: 3, resume } = step else {
        panic!("{step:?}")
    };
    let mut registers = [Value::Undefined; 3];
    // An unrelated heap must not invoke the callback at the same slot.
    let mut other = Realm::new(&Policy::default());
    let fuel = other.budget.used(Resource::Fuel);
    assert!(matches!(
        ready(jillclimb_string_replace::resume(
            &Local,
            &mut other.budget,
            &mut other.heap,
            &mut registers,
            resume,
            Ok(Value::Undefined)
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.budget.used(Resource::Fuel), fuel);
    step = ready(jillclimb_string_replace::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        &mut registers,
        resume,
        Ok(Value::Undefined),
    ))
    .unwrap();
    for index in [0.0, 1.0, 2.0] {
        let WorkStep::Run(CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, callback);
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(args.as_ref(), &[needle, Value::Number(index), subject]);
        step = ready(jillclimb_string_replace::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut registers,
            resume,
            Ok(literal),
        ))
        .unwrap();
    }
    let WorkStep::Run(CallStep::Complete(result)) = step else {
        panic!("{step:?}")
    };
    assert_eq!(r.text(result), [36, 38, 0xd800, 36, 38, 0xdc00, 36, 38]);
}

/// A returned object is converted with the string hint before proceeding.
/// Throws and Symbol conversions terminate replacement at the first match.
#[test]
fn returned_object() {
    let mut r = Realm::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(r.heap.reserve(&Local, &mut r.budget, roots + 16, 128)).unwrap();
    r.heap.initialize_roots(&Local, &mut r.budget).unwrap();
    let symbol = r
        .heap
        .create_well_known(&Local, &mut r.budget, WellKnownSymbol::ToPrimitive)
        .unwrap();
    let method = StringMethod::Replace;
    let f = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::String(method)),
            None,
        )
        .unwrap();
    let obj = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(
        r.heap
            .define(
                &Local,
                &mut r.budget,
                obj,
                PropertyKey::Symbol(symbol),
                Descriptor::data(Value::Object(f)).into()
            )
            .unwrap()
    );
    let args = [Value::Number(1.0), Value::Object(f)];
    let call = Call {
        receiver: Value::Number(211.0),
        new_target: None,
        args: &args,
    };
    let WorkStep::Run(CallStep::Call { resume, args, .. }) =
        ready(jillclimb_string_replace::begin(
            &Local,
            &mut r.budget,
            &mut r.heap,
            Method::select(method).unwrap(),
            call,
        ))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        args.as_ref(),
        &[r.string(&[49]), Value::Number(1.0), r.string(&[50, 49, 49])]
    );
    let next = ready(jillclimb_string_replace::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        &mut [],
        resume,
        Ok(Value::Object(obj)),
    ))
    .unwrap();
    let WorkStep::Run(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }) = next
    else {
        panic!()
    };
    assert_eq!(callee, f);
    assert_eq!(receiver, Value::Object(obj));
    assert_eq!(args.as_ref(), &[r.string(&b"string".map(u16::from))]);
    for (value, expected) in [
        (
            Ok(Value::Number(3.0)),
            BuiltinStep::Return(r.string(&[50, 51, 49])),
        ),
        (
            Ok(Value::Symbol(symbol)),
            BuiltinStep::Error(ErrorKind::Type),
        ),
        (
            Err(Value::Object(obj)),
            BuiltinStep::Throw(Value::Object(obj)),
        ),
    ] {
        let step = ready(jillclimb_string_replace::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut [],
            resume,
            value,
        ))
        .unwrap();
        let WorkStep::Run(CallStep::Complete(result)) = step else {
            panic!("{step:?}")
        };
        assert_eq!(result, expected);
    }
    // Even a thrown conversion reply must charge the issuing budget.
    let Limit::Finite(limit) = r.budget.policy().limit(Resource::Fuel) else {
        panic!("expected finite policy")
    };
    let remaining = limit - r.budget.used(Resource::Fuel);
    r.budget.spend(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(jillclimb_string_replace::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut [],
            resume,
            Err(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// A later throw cannot leave a partially composed string behind.
/// Malformed prepare replies fail before the first replacer call.
#[test]
fn late_throw() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let method = StringMethod::ReplaceAll;
        let receiver = r.string(&b"abb".map(u16::from));
        let needle = r.string(&[98]);
        let callee = r.callback(method);
        let args = [needle, Value::Object(callee)];
        let call = Call {
            receiver,
            args: &args,
            new_target: None,
        };
        let slots = r.heap.slot_count().unwrap();
        let WorkStep::Prepare { slots: 2, resume } = ready(jillclimb_string_replace::begin(
            &Local,
            &mut r.budget,
            &mut r.heap,
            Method::select(method).unwrap(),
            call,
        ))
        .unwrap() else {
            panic!()
        };
        let mut scratch = [Value::Undefined; 3];
        for len in [0, 1, 3] {
            assert!(matches!(
                ready(jillclimb_string_replace::resume(
                    &Local,
                    &mut r.budget,
                    &mut r.heap,
                    &mut scratch[..len],
                    resume,
                    Ok(Value::Undefined)
                )),
                Err(Fault::Capacity)
            ));
        }
        assert!(matches!(
            ready(jillclimb_string_replace::resume(
                &Local,
                &mut r.budget,
                &mut r.heap,
                &mut scratch[..2],
                resume,
                Ok(Value::Null),
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(scratch, [Value::Undefined; 3]);
        let mut registers = [Value::Undefined; 2];
        let mut step = ready(jillclimb_string_replace::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut registers,
            resume,
            Ok(Value::Undefined),
        ))
        .unwrap();
        for outcome in [Ok(Value::Number(5.0)), Err(Value::Null)] {
            let WorkStep::Run(CallStep::Call { resume, .. }) = step else {
                panic!("{step:?}")
            };
            step = ready(jillclimb_string_replace::resume(
                &Local,
                &mut r.budget,
                &mut r.heap,
                &mut registers,
                resume,
                outcome,
            ))
            .unwrap();
        }
        assert!(matches!(
            step,
            WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(Value::Null)))
        ));
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        assert!(
            r.heap
                .find(&Local, &mut r.budget, &b"a5".map(u16::from))
                .unwrap()
                .is_none()
        );
    }
}

/// Every fuel cutoff during search, callback resumption and output composition
/// leaves the subject intact. Only a complete result can publish a new slot.
#[test]
fn callback_fuel_boundaries() {
    let method = StringMethod::ReplaceAll;
    let units = [0x78, 0xdc00, 0xd800, 0xdc00];
    let prepare = |policy: &Policy| {
        let mut r = Realm::new(policy);
        let subject = r.string(&units);
        let needle = r.string(&[0xdc00]);
        let literal = r.string(&[36, 38]);
        let callback = r.callback(method);
        // Keep output admission independent of storage growth.
        ready(r.heap.reserve(&Local, &mut r.budget, 1, 5)).unwrap();
        (r, subject, needle, literal, callback)
    };
    let run = |r: &mut Realm, subject, needle, literal, callback| {
        let call = Call {
            receiver: subject,
            args: &[needle, Value::Object(callback)],
            new_target: None,
        };
        let step = ready(jillclimb_string_replace::begin(
            &Local,
            &mut r.budget,
            &mut r.heap,
            Method::select(method).unwrap(),
            call,
        ))?;
        let WorkStep::Prepare { slots: 2, resume } = step else {
            panic!("{step:?}")
        };
        let mut registers = [Value::Undefined; 2];
        let mut advance = |pending, value| {
            ready(jillclimb_string_replace::resume(
                &Local,
                &mut r.budget,
                &mut r.heap,
                &mut registers,
                pending,
                Ok(value),
            ))
        };
        let mut step = advance(resume, Value::Undefined)?;
        for (index, value) in [(1.0, literal), (3.0, Value::Number(-0.0))] {
            let WorkStep::Run(CallStep::Call {
                callee,
                receiver,
                args,
                resume,
            }) = step
            else {
                panic!("{step:?}")
            };
            assert_eq!(callee, callback);
            assert_eq!(receiver, Value::Undefined);
            assert_eq!(args.as_ref(), [needle, Value::Number(index), subject]);
            step = advance(resume, value)?;
        }
        let WorkStep::Run(CallStep::Complete(result)) = step else {
            panic!("{step:?}")
        };
        Ok::<_, Fault<std::collections::TryReserveError>>(result)
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut full, subject, needle, literal, callback) = prepare(&policy);
        let start = full.budget.used(Resource::Fuel);
        let result = run(&mut full, subject, needle, literal, callback).unwrap();
        let end = full.budget.used(Resource::Fuel);
        let expected = [0x78, 36, 38, 0xd800, 48];
        assert!(end > start);
        assert_eq!(full.text(result), expected);
        for limit in start..=end {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut r, subject, needle, literal, callback) = prepare(&policy);
            let slots = r.heap.slot_count().unwrap();
            let memory = r.budget.used(Resource::MemoryBytes);
            let result = run(&mut r, subject, needle, literal, callback);
            if limit < end {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(r.heap.slot_count().unwrap(), slots);
            } else {
                assert_eq!(r.text(result.unwrap()), expected);
                assert_eq!(r.heap.slot_count().unwrap(), slots + 1);
            }
            assert_eq!(r.text(BuiltinStep::Return(subject)), units);
            assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
        }
    }
}

/// A nonzero `BigInt` returned by a replacer uses the immutable formatter
/// before the next invocation, and contributes literal decimal text.
#[test]
fn returned_integer() {
    let mut r = Realm::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(r.heap.reserve(&Local, &mut r.budget, roots + 4, 32)).unwrap();
    r.heap.initialize_roots(&Local, &mut r.budget).unwrap();
    let formatter = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::BigInt(BigIntMethod::ToString)),
            None,
        )
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::BigIntToString, formatter)
        .unwrap();
    let args = [Value::Number(1.0), Value::Object(formatter)];
    let call = Call {
        receiver: Value::Number(1.0),
        new_target: None,
        args: &args,
    };
    let WorkStep::Run(CallStep::Call { resume, .. }) = ready(jillclimb_string_replace::begin(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Method::select(StringMethod::Replace).unwrap(),
        call,
    ))
    .unwrap() else {
        panic!()
    };
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(19));
    let WorkStep::Run(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }) = ready(jillclimb_string_replace::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        &mut [],
        resume,
        Ok(integer),
    ))
    .unwrap()
    else {
        panic!()
    };
    assert_eq!(callee, formatter);
    assert_eq!(receiver, integer);
    assert!(args.as_ref().is_empty());
    let digits = r.string(&b"-123".map(u16::from));
    let WorkStep::Run(CallStep::Complete(result)) = ready(jillclimb_string_replace::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        &mut [],
        resume,
        Ok(digits),
    ))
    .unwrap() else {
        panic!()
    };
    assert_eq!(r.text(result), &b"-123".map(u16::from));
}

/// Equal local slots never authorize dispatch on a different heap or payer.
#[test]
fn replacement_retains_its_heap_through_register_preparation() {
    let mut a = Realm::new(&Policy::default());
    let mut b = Realm::new(&Policy::default());
    let method = StringMethod::ReplaceAll;
    let receiver = a.string(&[97, 97]);
    let needle = a.string(&[97]);
    let callee = a.callback(method);
    assert_eq!(b.string(&[98, 98]), receiver);
    b.string(&[97]);
    assert_eq!(b.callback(StringMethod::Constructor), callee);
    let call = Call {
        receiver,
        new_target: None,
        args: &[needle, Value::Object(callee)],
    };
    let WorkStep::Prepare { slots: 2, resume } = ready(jillclimb_string_replace::begin(
        &Local,
        &mut a.budget,
        &mut a.heap,
        Method::select(method).unwrap(),
        call,
    ))
    .unwrap() else {
        panic!()
    };
    let mut registers = [Value::Null; 2];
    let try_step =
        |budget: &mut Budget, heap: &mut Heap<Local>, resume, registers: &mut [Value]| {
            ready(jillclimb_string_replace::resume(
                &Local,
                budget,
                heap,
                registers,
                resume,
                Ok(Value::Undefined),
            ))
        };
    let fuel = b.budget.used(Resource::Fuel);
    let wrong = try_step(&mut b.budget, &mut b.heap, resume, &mut registers);
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    let WorkStep::Run(CallStep::Call { resume, .. }) =
        try_step(&mut a.budget, &mut a.heap, resume, &mut registers).unwrap()
    else {
        panic!()
    };
    assert!(matches!(
        try_step(&mut b.budget, &mut a.heap, resume, &mut registers),
        Err(Fault::InvalidState)
    ));
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    assert!(matches!(registers, [Value::Null, Value::Null]));
    assert!(matches!(
        try_step(&mut a.budget, &mut a.heap, resume, &mut registers),
        Ok(WorkStep::Run(CallStep::Call { .. }))
    ));
}
