#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_steps::{Op, Resume, begin, resume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

// The parked getter fits the existing metered protocol step.
const _: () = assert!(size_of::<Resume>() <= 48);

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 32, 96)).unwrap();
        Self { heap, budget }
    }

    fn object(&mut self, parent: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, parent)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, kind: Kind) {
        let desc = Descriptor {
            kind,
            configurable: true,
            enumerable: false,
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc.into())
                .unwrap()
        );
    }

    fn start(&mut self, op: Op) -> CallStep<Resume> {
        ready(begin(&Local, &mut self.budget, &mut self.heap, op)).unwrap()
    }

    fn send(&mut self, step: Resume, value: Value) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            step,
            Ok(value),
        ))
        .unwrap()
    }

    fn key(&mut self, name: &str) -> PropertyKey {
        PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }
}

fn called(
    step: CallStep<Resume>,
    function: ObjectId,
    object: ObjectId,
    expected: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Object(object));
    assert_eq!(args.as_ref(), expected);
    resume
}

fn returned(step: CallStep<Resume>) -> Value {
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        panic!("{step:?}")
    };
    value
}

/// Getters use the child as this. `LastLength` explicitly coerces with
/// a number hint after the getter and clamps the result as `ToLength`.
#[test]
fn inherited_access_and_conversion() {
    let mut r = Realm::new();
    let fun = r.heap.intrinsic(Intrinsic::String).unwrap();
    let parent = r.object(None);
    let id = r.object(Some(parent));
    let key = r.key("lastIndex");
    r.define(
        parent,
        key,
        Kind::Accessor {
            get: Some(fun),
            set: Some(fun),
        },
    );
    let get = called(r.start(Op::LastLength(id)), fun, id, &[]);
    let obj = r.object(None);
    let key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    r.define(
        obj,
        key,
        Kind::Data {
            value: Value::Object(fun),
            writable: true,
        },
    );
    let hint = Value::String(r.heap.intern_str(&Local, &mut r.budget, "number").unwrap());
    let convert = called(r.send(get, Value::Object(obj)), fun, obj, &[hint]);
    for (number, expected) in [
        (-0.0, 0.0),
        (2.8, 2.0),
        (f64::INFINITY, 9_007_199_254_740_991.0),
        (-1.0, 0.0),
    ] {
        assert!(
            returned(r.send(convert, Value::Number(number))).same_value(Value::Number(expected))
        );
    }
    let set = called(
        r.start(Op::SetIndex(id, Value::Object(obj))),
        fun,
        id,
        &[Value::Object(obj)],
    );
    assert_eq!(returned(r.send(set, Value::Null)), Value::Undefined);
    for after in [get, convert, set] {
        let thrown = Value::Object(obj);
        let step = ready(resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            after,
            Err(thrown),
        ))
        .unwrap();
        assert!(matches!(step,CallStep::Complete(BuiltinStep::Throw(actual)) if actual==thrown));
    }
    // Exhaust the issuing account so each suspended step sees zero fuel.
    let Limit::Finite(maximum) = r.budget.policy().limit(Resource::Fuel) else {
        panic!("expected a bounded meter");
    };
    let remaining = maximum - r.budget.used(Resource::Fuel);
    r.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    for after in [get, convert, set] {
        let step = ready(resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            after,
            Err(Value::Object(obj)),
        ));
        assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
    }
}

/// Index reads preserve raw values. Only the whole-match operation
/// stringifies element zero, and a symbol cannot be stringified.
#[test]
fn captures_and_length() {
    let mut r = Realm::new();
    let id = r.object(None);
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    for name in ["index", "groups", "0", "9007199254740991"] {
        let key = r.key(name);
        r.define(
            id,
            key,
            Kind::Data {
                value: symbol,
                writable: true,
            },
        );
    }
    for op in [
        Op::GetIndex(id, 0),
        Op::GetIndex(id, 9_007_199_254_740_991),
        Op::Index(id),
        Op::Groups(id),
    ] {
        assert_eq!(returned(r.start(op)), symbol);
    }
    assert!(matches!(
        r.start(Op::Whole(id)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    assert_eq!(returned(r.start(Op::GetIndex(id, 1))), Value::Undefined);
    let key = r.key("length");
    r.define(
        id,
        key,
        Kind::Data {
            value: Value::Number(2.5),
            writable: true,
        },
    );
    assert_eq!(returned(r.start(Op::GetLength(id))), Value::Number(2.0));
    let value = Value::Number(-0.0);
    assert!(returned(r.start(Op::Number(value))).same_value(value));
    let Value::String(text) = returned(r.start(Op::String(value))) else {
        panic!()
    };
    assert_eq!(r.heap.string(text).unwrap(), &[48]);
}

/// Setting an absent lastIndex creates an ordinary own data property.
/// Even an identical value fails if the property is non-writable.
#[test]
fn strict_writes() {
    let mut r = Realm::new();
    let id = r.object(None);
    let value = Value::Number(-0.0);
    assert_eq!(returned(r.start(Op::SetIndex(id, value))), Value::Undefined);
    assert!(returned(r.start(Op::LastIndex(id))).same_value(value));
    let key = r.key("lastIndex");
    r.define(
        id,
        key,
        Kind::Data {
            value,
            writable: false,
        },
    );
    assert!(matches!(
        r.start(Op::SetIndex(id, value)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
}

/// Creating the first "lastIndex" uses one commit for the key and data.
/// Every smaller fuel allowance leaves no key and the same receiver can retry.
#[test]
fn absent_key_is_atomic() {
    for kind in [
        ObjectKind::Ordinary,
        ObjectKind::Array {
            length: 0,
            writable: false,
        },
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 3, 9)).unwrap();
        let id = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let mut limit = Policy::permissive();
        let write = Op::SetIndex(id, Value::Null);
        for fuel in 0..64 {
            limit.set(Resource::Fuel, Limit::Finite(fuel));
            let mut attempt = Budget::new(&limit);
            heap = ready(heap.duplicate(&Local, attempt.host_setup().budget())).unwrap();
            match ready(begin(&Local, &mut attempt, &mut heap, write)) {
                Ok(step) => {
                    assert_eq!(returned(step), Value::Undefined);
                    break;
                }
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(heap.slot_count().unwrap(), 1);
                    assert!(
                        heap.find(&Local, &mut budget, &b"lastIndex".map(u16::from))
                            .unwrap()
                            .is_none()
                    );
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(heap.slot_count().unwrap(), 3);
        let mut heap = ready(heap.duplicate(&Local, &mut budget)).unwrap();
        let read = ready(begin(&Local, &mut budget, &mut heap, Op::LastIndex(id))).unwrap();
        assert_eq!(returned(read), Value::Null);
    }
}

/// Inline text stays temporary. Symbols fail and a nonzero `BigInt` is
/// formatted only by the protected formatter, also after object coercion.
#[test]
fn temporary_text_and_integer_formatter() {
    let mut r = Realm::new();
    let before = r.heap.slot_count().unwrap();
    for raw in [
        Value::Number(-0.0),
        Value::Number(12_367.25),
        Value::Null,
        Value::Undefined,
        Value::Boolean(true),
    ] {
        let step = r.start(Op::Text(raw));
        assert!(returned(step).same_value(raw));
        assert_eq!(r.heap.slot_count().unwrap(), before);
    }
    let key = r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    assert!(matches!(
        r.start(Op::Text(Value::Symbol(key))),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let obj = r.object(None);
    let fun = r.heap.intrinsic(Intrinsic::BigInt).unwrap();
    r.define(
        obj,
        PropertyKey::Symbol(key),
        Kind::Data {
            value: Value::Object(fun),
            writable: true,
        },
    );
    let hint = Value::String(r.heap.intern_str(&Local, &mut r.budget, "string").unwrap());
    let convert = called(r.start(Op::Text(Value::Object(obj))), fun, obj, &[hint]);
    let formatter = r.heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    let raw = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(17));
    let direct = r.start(Op::String(raw));
    let indirect = r.send(convert, raw);
    let formatted = Value::String(
        r.heap
            .intern_str(&Local, &mut r.budget, "9876543210")
            .unwrap(),
    );
    for step in [direct, indirect] {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: state,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, formatter);
        assert_eq!(receiver, raw);
        assert!(args.as_ref().is_empty());
        assert_eq!(returned(r.send(state, formatted)), formatted);
        let wrong = ready(resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            state,
            Ok(Value::Null),
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)));
    }
}

/// Advancing an empty global match reads an observable length and writes
/// exactly once, including at the end of input and the largest length.
#[test]
fn advance_after_empty_match() {
    let mut r = Realm::new();
    let id = r.object(None);
    let input = r
        .heap
        .intern(&Local, &mut r.budget, &[0xd83d, 0xdc1b, 0xdc00])
        .unwrap();
    let key = r.key("lastIndex");
    let fun = r.heap.intrinsic(Intrinsic::String).unwrap();
    r.define(
        id,
        key,
        Kind::Accessor {
            get: Some(fun),
            set: Some(fun),
        },
    );
    for (unicode, read, written) in [
        (false, -0.0, 1.0),
        (true, -0.0, 2.0),
        (true, 1.125, 2.0),
        (true, 2.0, 3.0),
        (true, 3.0, 4.0),
        (true, f64::INFINITY, 9_007_199_254_740_992.0),
    ] {
        let op = Op::Advance {
            receiver: id,
            input,
            unicode,
        };
        let get = called(r.start(op), fun, id, &[]);
        let set = called(
            r.send(get, Value::Number(read)),
            fun,
            id,
            &[Value::Number(written)],
        );
        assert_eq!(
            returned(r.send(set, Value::Boolean(false))),
            Value::Undefined
        );
    }
    let op = Op::Advance {
        receiver: id,
        input,
        unicode: true,
    };
    let get = called(r.start(op), fun, id, &[]);
    // A copied heap has the same payer and IDs, but cannot receive this advance.
    let mut copy = ready(r.heap.duplicate(&Local, &mut r.budget)).unwrap();
    let prior = Kind::Data {
        value: Value::Number(99.0),
        writable: true,
    };
    let desc = Descriptor {
        kind: prior,
        enumerable: false,
        configurable: true,
    };
    assert!(
        copy.define(&Local, &mut r.budget, id, key, desc.into())
            .unwrap()
    );
    let spent = r.budget.used(Resource::Fuel);
    let reply = ready(resume(
        &Local,
        &mut r.budget,
        &mut copy,
        get,
        Ok(Value::Number(0.0)),
    ));
    let thrown = ready(resume(
        &Local,
        &mut r.budget,
        &mut copy,
        get,
        Err(Value::Null),
    ));
    let after = r.budget.used(Resource::Fuel);
    let live = copy.own(&Local, &mut r.budget, id, key).unwrap().unwrap();
    assert!(
        matches!(
            live.kind,
            Kind::Data {
                value: Value::Number(99.0),
                ..
            }
        ),
        "{live:?}"
    );
    assert!(matches!(reply, Err(Fault::InvalidState)));
    assert!(matches!(thrown, Err(Fault::InvalidState)));
    assert_eq!(after, spent);
    let key = r.key("0");
    let number = Value::Number(-0.0);
    r.define(
        id,
        key,
        Kind::Data {
            value: number,
            writable: true,
        },
    );
    let before = r.heap.slot_count().unwrap();
    assert!(returned(r.start(Op::WholeText(id))).same_value(number));
    assert_eq!(r.heap.slot_count().unwrap(), before);
    let sym = r.heap.well_known(WellKnownSymbol::Match).unwrap();
    assert!(matches!(
        r.send(get, Value::Symbol(sym)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
}
/// Effectful flags can remain inline through both a getter and an
/// object conversion. The ordinary flags operation still yields a string.
#[test]
fn temporary_flags() {
    let mut r = Realm::new();
    let fun = r.heap.intrinsic(Intrinsic::String).unwrap();
    let id = r.object(None);
    let obj = r.object(None);
    let key = r.key("flags");
    r.define(
        id,
        key,
        Kind::Accessor {
            get: Some(fun),
            set: None,
        },
    );
    let key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    r.define(
        obj,
        key,
        Kind::Data {
            value: Value::Object(fun),
            writable: true,
        },
    );
    let hint = Value::String(r.heap.intern_str(&Local, &mut r.budget, "string").unwrap());
    let before = r.heap.slot_count().unwrap();
    let number = Value::Number(73_511.25);
    let get = called(r.start(Op::FlagsText(id)), fun, id, &[]);
    let convert = called(r.send(get, Value::Object(obj)), fun, obj, &[hint]);
    assert_eq!(returned(r.send(convert, number)), number);
    assert_eq!(r.heap.slot_count().unwrap(), before);
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    assert!(matches!(
        r.send(convert, symbol),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let get = called(r.start(Op::Flags(id)), fun, id, &[]);
    // A foreign raw flags reply must neither publish a string nor forward a throw.
    let mut copy = ready(r.heap.duplicate(&Local, &mut r.budget)).unwrap();
    let before = copy.slot_count().unwrap();
    let fuel = r.budget.used(Resource::Fuel);
    for reply in [Ok(number), Err(Value::Null)] {
        let step = ready(resume(&Local, &mut r.budget, &mut copy, get, reply));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
        assert_eq!(r.budget.used(Resource::Fuel), fuel);
        assert_eq!(copy.slot_count().unwrap(), before);
    }
    let Value::String(value) = returned(r.send(get, number)) else {
        panic!()
    };
    assert_eq!(r.heap.string(value).unwrap(), b"73511.25".map(u16::from));
}

/// A copied heap cannot spend fuel on a numeric reply issued to the original.
#[test]
fn numeric_reply_checks_its_heap_before_fuel() {
    use jillclimb_regexp_steps::number;

    let mut r = Realm::new();
    let obj = r.object(None);
    let key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let fun = r.heap.intrinsic(Intrinsic::Number).unwrap();
    r.define(
        obj,
        key,
        Kind::Data {
            value: Value::Object(fun),
            writable: true,
        },
    );
    let step = ready(number(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Value::Object(obj),
        None,
    ))
    .unwrap();
    let CallStep::Call { resume, .. } = step else {
        panic!("expected conversion")
    };
    let mut copy = ready(r.heap.duplicate(&Local, &mut r.budget)).unwrap();
    let spent = r.budget.used(Resource::Fuel);
    let reply = Value::Number(42.0);
    let wrong = ready(number(
        &Local,
        &mut r.budget,
        &mut copy,
        reply,
        Some(resume),
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(r.budget.used(Resource::Fuel), spent);
    let result = ready(number(
        &Local,
        &mut r.budget,
        &mut r.heap,
        reply,
        Some(resume),
    ))
    .unwrap();
    assert!(matches!(result, CallStep::Complete(BuiltinStep::Return(value)) if value == reply));
}
