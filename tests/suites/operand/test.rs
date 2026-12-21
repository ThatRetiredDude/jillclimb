#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, ReflectMethod, WellKnownSymbol};
use jillclimb_operand::{Resume, begin_binary, begin_unary, resume};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_value::{PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    integers: BigInts<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let n = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, n + 32, 128)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        for name in [WellKnownSymbol::ToPrimitive, WellKnownSymbol::HasInstance] {
            heap.create_well_known(&Local, &mut budget, name).unwrap();
        }
        Self {
            heap,
            integers: BigInts::new(),
            budget,
        }
    }

    fn object(&mut self, hook: WellKnownSymbol) -> Value {
        let key = PropertyKey::Symbol(self.heap.well_known(hook).unwrap());
        self.with_method(key)
    }

    fn with_method(&mut self, key: PropertyKey) -> Value {
        let object = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
        let method = self
            .heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    key,
                    Partial::value(Value::Object(method))
                )
                .unwrap()
        );
        Value::Object(object)
    }

    fn text(&mut self, s: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, s.len())).unwrap();
        Value::String(self.heap.intern_str(&Local, &mut self.budget, s).unwrap())
    }

    fn integer(&mut self, s: &str) -> Value {
        let units: Vec<_> = s.encode_utf16().collect();
        let id = ready(jillclimb_bigint_ops::from_string(
            &Local,
            &mut self.budget,
            &mut self.integers,
            &units,
        ))
        .unwrap()
        .unwrap();
        Value::BigInt(id)
    }

    fn binary(&mut self, op: BinaryOp, left: Value, right: Value) -> CallStep<Resume> {
        ready(begin_binary(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.integers,
            op,
            left,
            right,
        ))
        .unwrap()
    }

    fn resume(&mut self, state: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.integers,
            state,
            result,
        ))
        .unwrap()
    }

    fn hook(&self, step: CallStep<Resume>, input: Value, hint: &str) -> Resume {
        let CallStep::Call {
            receiver,
            args,
            resume,
            ..
        } = step
        else {
            panic!("expected callback, got {step:?}")
        };
        assert_eq!(receiver, input);
        let [Value::String(name)] = args.as_ref() else {
            panic!("expected hint")
        };
        assert!(
            self.heap
                .string(*name)
                .unwrap()
                .iter()
                .copied()
                .eq(hint.encode_utf16())
        );
        resume
    }
}

fn done(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("expected immediate result, got {step:?}")
    };
    result
}

fn boolean(value: bool) -> BuiltinStep {
    BuiltinStep::Return(Value::Boolean(value))
}

/// Addition uses the default hint on both operands, left before right.
/// Only the returned primitives decide between addition and concatenation.
#[test]
fn addition_callbacks() {
    let mut r = Realm::new();
    let left = r.object(WellKnownSymbol::ToPrimitive);
    let right = r.object(WellKnownSymbol::ToPrimitive);
    let step = r.binary(BinaryOp::Add, left, right);
    let first = r.hook(step, left, "default");
    let big = r.integer("9007199254740993");
    let step = r.resume(first, Ok(big));
    let second = r.hook(step, right, "default");
    // A peer table can charge the same payer and assign the same slot to 7n.
    let mut peer = BigInts::new();
    let alias = ready(jillclimb_bigint_ops::from_string(
        &Local,
        &mut r.budget,
        &mut peer,
        &[u16::from(b'7')],
    ))
    .unwrap()
    .unwrap();
    assert!(matches!(big, Value::BigInt(id) if id.index() == alias.index()));
    assert_ne!(big, Value::BigInt(alias));
    let suffix = r.text("!");
    let fuel = r.budget.used(Resource::Fuel);
    let changed = ready(resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        &mut peer,
        second,
        Ok(suffix),
    ));
    assert!(matches!(changed, Err(Fault::InvalidState)), "{changed:?}");
    assert_eq!(r.budget.used(Resource::Fuel), fuel);
    assert_eq!(
        done(r.resume(second, Ok(suffix))),
        BuiltinStep::Return(r.text("9007199254740993!"))
    );
}

/// Numeric conversion of a left symbol fails before the right hook.
/// Ordering and addition first obtain both primitives, so a throw wins.
#[test]
fn conversion_order() {
    let mut r = Realm::new();
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let object = r.object(WellKnownSymbol::ToPrimitive);
    assert_eq!(
        done(r.binary(BinaryOp::Multiply, symbol, object)),
        BuiltinStep::Error(ErrorKind::Type)
    );
    for (op, hint) in [(BinaryOp::Greater, "number"), (BinaryOp::Add, "default")] {
        let step = r.binary(op, symbol, object);
        let state = r.hook(step, object, hint);
        assert_eq!(
            done(r.resume(state, Err(object))),
            BuiltinStep::Throw(object)
        );
    }
    assert_eq!(
        done(r.binary(BinaryOp::Equal, object, Value::Null)),
        boolean(false)
    );
    assert_eq!(
        done(r.binary(BinaryOp::Equal, object, object)),
        boolean(true)
    );
    assert_eq!(
        done(r.binary(BinaryOp::StrictEqual, symbol, object)),
        boolean(false)
    );
    assert_eq!(
        done(r.binary(BinaryOp::In, object, Value::Null)),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let step = r.binary(BinaryOp::In, object, object);
    let state = r.hook(step, object, "string");
    assert_eq!(done(r.resume(state, Ok(symbol))), boolean(true));
}

/// Comparisons preserve exact integers beyond 2^53 and reject fractional
/// string spellings without rounding. Invalid order is false even for <=.
#[test]
fn mixed_integers() {
    let mut r = Realm::new();
    let prototype = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, None)
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::TypeErrorPrototype, prototype)
        .unwrap();
    let big = r.integer("9007199254740993");
    let near = Value::Number(9_007_199_254_740_992.0);
    let exact = r.text("9007199254740993");
    let invalid = r.text("1.0");
    for (op, left, right, expected) in [
        (BinaryOp::Greater, big, near, true),
        (BinaryOp::Less, near, big, true),
        (BinaryOp::Equal, big, near, false),
        (BinaryOp::Equal, exact, big, true),
        (BinaryOp::NotEqual, big, invalid, true),
        (BinaryOp::GreaterEqual, big, invalid, false),
        (BinaryOp::LessEqual, invalid, big, false),
        (BinaryOp::StrictEqual, big, exact, false),
        (BinaryOp::LessEqual, big, Value::Number(f64::NAN), false),
    ] {
        assert_eq!(done(r.binary(op, left, right)), boolean(expected));
    }
    let BuiltinStep::Throw(Value::Object(error)) = done(r.binary(BinaryOp::Add, big, near)) else {
        panic!("expected an intrinsic error");
    };
    assert_eq!(r.heap.kind(error).unwrap(), ObjectKind::Error);
    assert_eq!(r.heap.prototype(error).unwrap(), Some(prototype));
    let one = r.integer("1");
    assert_eq!(
        done(r.binary(BinaryOp::Subtract, big, one)),
        BuiltinStep::Return(r.integer("9007199254740992"))
    );
}

/// Both orders must finish the metered numeric string scan before producing
/// a mixed arithmetic error. Exhaustion cannot publish a guest exception.
#[test]
fn mixed_arithmetic_meters_either_string_operand() {
    let mut r = Realm::new();
    let integer = r.integer("-3");
    let text = r.text(&format!("{}4", " ".repeat(2048)));
    let slots = r.heap.slot_count().unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(1024));
        for (left, right) in [(integer, text), (text, integer)] {
            assert!(matches!(
                ready(begin_binary(
                    &Local,
                    &mut Budget::new(&policy),
                    &mut r.heap,
                    &mut r.integers,
                    BinaryOp::Subtract,
                    left,
                    right
                )),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
            assert_eq!(r.heap.slot_count().unwrap(), slots);
        }
    }
}

/// `IsLessThan` applies `StringToBigInt` to the returned primitive. A
/// fractional spelling is unordered regardless of which hook returned it.
#[test]
fn fractional_string_from_callback() {
    let mut r = Realm::new();
    let zero = r.integer("0");
    let fraction = r.text("1.5");
    let exotic = r.object(WellKnownSymbol::ToPrimitive);
    let name = r.heap.intern_str(&Local, &mut r.budget, "valueOf").unwrap();
    let ordinary = r.with_method(PropertyKey::String(name));
    for object in [ordinary, exotic] {
        let step = r.binary(BinaryOp::Less, zero, object);
        let state = if object == exotic {
            r.hook(step, object, "number")
        } else {
            let CallStep::Call {
                receiver,
                args,
                resume,
                ..
            } = step
            else {
                panic!("expected valueOf")
            };
            assert_eq!(receiver, object);
            assert!(args.as_ref().is_empty());
            resume
        };
        assert_eq!(done(r.resume(state, Ok(fraction))), boolean(false));
    }
}

/// Unary operators preserve integer types across callbacks. Custom
/// instance checks receive their unconverted argument and test truthiness.
#[test]
fn unary_and_instance() {
    let mut r = Realm::new();
    let object = r.object(WellKnownSymbol::ToPrimitive);
    let one = r.integer("1");
    let step = ready(begin_unary(
        &Local,
        &mut r.budget,
        &mut r.heap,
        &mut r.integers,
        UnaryOp::BitNot,
        object,
    ))
    .unwrap();
    let state = r.hook(step, object, "number");
    assert_eq!(
        done(r.resume(state, Ok(one))),
        BuiltinStep::Return(r.integer("-2"))
    );
    let handler = r.object(WellKnownSymbol::HasInstance);
    let CallStep::Call {
        receiver,
        args,
        resume,
        ..
    } = r.binary(BinaryOp::InstanceOf, object, handler)
    else {
        panic!("expected custom method")
    };
    assert_eq!(receiver, handler);
    assert_eq!(args.as_ref(), &[object]);
    assert_eq!(done(r.resume(resume, Ok(one))), boolean(true));
}

/// Numeric names can find virtual indices and inherited properties.
/// Neither a hit nor a miss consumes a permanent string slot.
#[test]
fn transient_property_names() {
    let mut r = Realm::new();
    let text = r.heap.intern_str(&Local, &mut r.budget, "abcdef").unwrap();
    let parent = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::String(text), None)
        .unwrap();
    let child = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let name = r
        .heap
        .intern_str(&Local, &mut r.budget, "9007199254740993")
        .unwrap();
    assert!(
        r.heap
            .define(
                &Local,
                &mut r.budget,
                parent,
                PropertyKey::String(name),
                Partial::value(Value::Undefined)
            )
            .unwrap()
    );
    let slots = r.heap.slot_count().unwrap();
    for (key, expected) in [
        (Value::Number(-0.0), true),
        (r.integer("0"), true),
        (r.integer("5"), true),
        (r.integer("9007199254740993"), true),
        (r.integer("-9007199254740993"), false),
        (Value::Number(9_007_199_254_740_992.0), false),
        (Value::Undefined, false),
    ] {
        assert_eq!(
            done(r.binary(BinaryOp::In, key, Value::Object(child))),
            boolean(expected)
        );
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}

/// Exhaustion after formatting an integer key rolls back the temporary
/// spelling. Replays at every fuel cutoff leave the same heap contents.
#[test]
fn membership_cutoffs() {
    let mut r = Realm::new();
    let key = r.integer("-9007199254740993");
    let input = r.object(WellKnownSymbol::ToPrimitive);
    let slots = r.heap.slot_count().unwrap();
    let start = r.budget.used(Resource::Fuel);
    assert_eq!(done(r.binary(BinaryOp::In, key, input)), boolean(false));
    let needed = r.budget.used(Resource::Fuel) - start;
    assert!(needed > 1);
    for fuel in 0..=needed {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(start + fuel));
        let mut r = Realm::with_policy(&policy);
        let key = r.integer("-9007199254740993");
        let input = r.object(WellKnownSymbol::ToPrimitive);
        assert_eq!(r.budget.used(Resource::Fuel), start);
        let step = ready(begin_binary(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut r.integers,
            BinaryOp::In,
            key,
            input,
        ));
        if fuel < needed {
            assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
        } else {
            assert_eq!(done(step.unwrap()), boolean(false));
        }
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}

/// Only a scheduled presence check can retain a formatted integer key.
/// Callback throws and terminal failures remain distinct on resumption.
#[test]
fn intercepted_membership() {
    let mut policy = Policy::permissive();
    let limit = 1_000_000;
    policy.set(Resource::Fuel, Limit::Finite(limit));
    let mut r = Realm::with_policy(&policy);
    let handler = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let proxy = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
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
    let target = Value::Object(
        r.heap
            .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, Some(proxy))
            .unwrap(),
    );
    let input = r.object(WellKnownSymbol::ToPrimitive);
    let number = r.integer("-9007199254740993");
    let count = r.heap.slot_count().unwrap();
    assert!(matches!(
        ready(begin_binary(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut r.integers,
            BinaryOp::In,
            number,
            target
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(r.heap.slot_count().unwrap(), count);

    let has = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Has)),
            None,
        )
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::ReflectHas, has)
        .unwrap();
    let step = r.binary(BinaryOp::In, input, target);
    let state = r.hook(step, input, "string");
    let count = r.heap.slot_count().unwrap();
    let step = r.resume(state, Ok(number));
    let CallStep::Call {
        callee,
        args: Arguments::Two([owner, Value::String(key)]),
        resume: next,
        ..
    } = step
    else {
        panic!("missing protected Has")
    };
    assert_eq!(callee, has);
    assert_eq!(owner, Value::Object(proxy));
    assert_eq!(r.heap.slot_count().unwrap(), count + 1);
    assert_eq!(
        r.heap.string(key).unwrap(),
        b"-9007199254740993".map(u16::from)
    );
    let mut peer = Realm::new();
    let fuel = peer.budget.used(Resource::Fuel);
    let changed = ready(resume(
        &Local,
        &mut peer.budget,
        &mut peer.heap,
        &mut peer.integers,
        next,
        Ok(Value::Boolean(false)),
    ));
    assert!(matches!(changed, Err(Fault::InvalidState)), "{changed:?}");
    assert_eq!(peer.budget.used(Resource::Fuel), fuel);
    assert_eq!(
        done(r.resume(next, Ok(Value::Boolean(false)))),
        boolean(false)
    );
    assert_eq!(done(r.resume(next, Err(input))), BuiltinStep::Throw(input));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut r.integers,
            next,
            Ok(Value::Undefined)
        )),
        Err(Fault::InvalidState)
    ));
    // Only the original meter may pay for the final throw.
    let remaining = limit - r.budget.used(Resource::Fuel);
    r.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut r.integers,
            next,
            Err(input)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}
