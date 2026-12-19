#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_species::check_inert;
use jillclimb_regexp_split_call::{Resume, begin, resume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    registers: Vec<Value>,
    rx: ObjectId,
    splitter: ObjectId,
    matched: ObjectId,
    constructor: ObjectId,
    hook: ObjectId,
}

impl Realm {
    fn new(flags: &str) -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 40, 256)).unwrap();
        let [rx, splitter, matched] = core::array::from_fn(|_| {
            heap.create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                .unwrap()
        });
        let constructor = heap.intrinsic(Intrinsic::Array).unwrap();
        let hook = heap.intrinsic(Intrinsic::String).unwrap();
        let mut f = Self {
            heap,
            budget,
            registers: Vec::new(),
            rx,
            splitter,
            matched,
            constructor,
            hook,
        };
        f.set(rx, "constructor", Value::Object(rx));
        let species = PropertyKey::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
        f.define(rx, species, Descriptor::data(Value::Object(constructor)));
        let flags = f.text(flags);
        f.set(rx, "flags", flags);
        f.set(splitter, "exec", Value::Object(hook));
        f
    }

    fn text(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn key(&mut self, key: &str) -> PropertyKey {
        PropertyKey::String(self.heap.intern_str(&Local, &mut self.budget, key).unwrap())
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, descriptor: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
    }

    fn set(&mut self, id: ObjectId, key: &str, value: Value) {
        let key = self.key(key);
        self.define(id, key, Descriptor::data(value));
    }

    fn getter(&mut self, id: ObjectId, key: &str) {
        let key = self.key(key);
        self.define(
            id,
            key,
            Descriptor {
                configurable: true,
                enumerable: true,
                kind: Kind::Accessor {
                    get: Some(self.hook),
                    set: Some(self.hook),
                },
            },
        );
    }

    fn get(&mut self, id: ObjectId, key: &str) -> Value {
        let key = self.key(key);
        let Kind::Data { value, .. } = self
            .heap
            .own(&Local, &mut self.budget, id, key)
            .unwrap()
            .unwrap()
            .kind
        else {
            panic!()
        };
        value
    }

    fn start(&mut self, subject: Value, limit: Value) -> WorkStep<Resume> {
        self.registers.clear();
        let call = Call {
            receiver: Value::Object(self.rx),
            new_target: None,
            args: &[subject, limit],
        };
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            call,
            check_inert,
        ))
        .unwrap()
    }

    fn pass(&mut self, after: Resume, value: Value) -> WorkStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.registers,
            after,
            Ok(value),
            check_inert,
        ))
        .unwrap()
    }

    fn grow(&mut self, mut step: WorkStep<Resume>) -> WorkStep<Resume> {
        while let WorkStep::Prepare {
            slots,
            resume: after,
        } = step
        {
            assert_eq!(slots, self.registers.len() + 2);
            self.registers.resize(slots, Value::Undefined);
            step = self.pass(after, Value::Undefined);
        }
        step
    }

    fn construct(&mut self, step: WorkStep<Resume>, flags: &str) -> WorkStep<Resume> {
        let WorkStep::Run(CallStep::Forward {
            callee,
            new_target,
            receiver,
            args: Source::Values(args),
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.constructor);
        assert_eq!(new_target, Some(callee));
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(args.as_ref(), [Value::Object(self.rx), self.text(flags)]);
        self.pass(resume, Value::Object(self.splitter))
    }

    fn call(&self, step: WorkStep<Resume>, object: ObjectId, args: &[Value]) -> Resume {
        let WorkStep::Run(CallStep::Call {
            callee,
            receiver,
            args: actual,
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.hook);
        assert_eq!(receiver, Value::Object(object));
        assert_eq!(actual.as_ref(), args);
        resume
    }

    fn result(&mut self, step: WorkStep<Resume>, expected: &[Value]) {
        let BuiltinStep::Return(Value::Object(id)) = complete(self.grow(step)) else {
            panic!()
        };
        let ObjectKind::Array {
            length,
            writable: true,
        } = self.heap.kind(id).unwrap()
        else {
            panic!()
        };
        assert_eq!(usize::try_from(length).unwrap(), expected.len());
        for (i, &v) in expected.iter().enumerate() {
            assert!(self.get(id, &i.to_string()).same_value(v));
        }
    }
}

fn complete(step: WorkStep<Resume>) -> BuiltinStep {
    let WorkStep::Run(CallStep::Complete(value)) = step else {
        panic!("{step:?}")
    };
    value
}

/// Input coercion, species and flags precede construction and limit
/// conversion. Even a limit wrapping to zero performs all four steps.
#[test]
fn callback_order_and_zero_limit() {
    let mut f = Realm::new("");
    let exotic = PropertyKey::Symbol(f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    f.define(f.matched, exotic, Descriptor::data(Value::Object(f.hook)));
    f.getter(f.rx, "constructor");
    f.getter(f.rx, "flags");
    f.getter(f.splitter, "exec");
    let string = f.text("string");
    let number = f.text("number");
    let arg = Value::Object(f.matched);
    let step = f.start(arg, arg);
    let after = f.call(step, f.matched, &[string]);
    let step = f.pass(after, Value::Boolean(true));
    let after = f.call(step, f.rx, &[]);
    let step = f.pass(after, Value::Object(f.rx));
    let after = f.call(step, f.rx, &[]);
    f.set(f.rx, "constructor", Value::Null);
    let text = f.text("??vvgguu??");
    let step = f.pass(after, text);
    let step = f.construct(step, "??vvgguu??y");
    let after = f.call(step, f.matched, &[number]);
    let step = f.pass(after, Value::Number(4_294_967_296.0));
    f.result(step, &[]);
}

/// Failed searches advance by code point for v. Successful matches clamp
/// the end and copy raw captures without ever reading the whole match.
#[test]
fn guest_search_and_captures() {
    let mut f = Realm::new("vy");
    let input = f.text("🐛:");
    let before = f.text("🐛");
    let empty = f.text("");
    let object = Value::Object(f.splitter);
    let sym = Value::Symbol(f.heap.well_known(WellKnownSymbol::Match).unwrap());
    f.getter(f.splitter, "lastIndex");
    f.getter(f.splitter, "exec");
    for key in ["0", "index", "length", "2"] {
        f.getter(f.matched, key);
    }
    f.set(f.matched, "1", object);
    f.set(f.matched, "3", Value::Number(-0.0));
    let step = f.start(input, Value::Undefined);
    let step = f.construct(step, "vy");
    let set = f.call(step, f.splitter, &[Value::Number(0.0)]);
    let step = f.pass(set, Value::Null);
    let getter = f.call(step, f.splitter, &[]);
    let step = f.pass(getter, Value::Object(f.hook));
    let exec = f.call(step, f.splitter, &[input]);
    f.set(f.splitter, "exec", Value::Object(f.hook));
    let step = f.pass(exec, Value::Null);
    let set = f.call(step, f.splitter, &[Value::Number(2.0)]);
    let step = f.pass(set, Value::Undefined);
    let exec = f.call(step, f.splitter, &[input]);
    let step = f.pass(exec, Value::Object(f.matched));
    let end = f.call(step, f.splitter, &[]);
    let step = f.pass(end, Value::Number(f64::INFINITY));
    let step = f.grow(step);
    let len = f.call(step, f.matched, &[]);
    let step = f.pass(len, Value::Number(5.75));
    let step = f.grow(step);
    let second = f.call(step, f.matched, &[]);
    f.set(f.matched, "1", Value::Null);
    let step = f.pass(second, sym);
    f.result(
        step,
        &[
            before,
            object,
            sym,
            Value::Number(-0.0),
            Value::Undefined,
            empty,
        ],
    );
}

/// An empty subject only calls exec. The resulting object is never read.
/// Non-object values other than null are errors.
#[test]
fn empty_subject() {
    let mut f = Realm::new("y");
    f.getter(f.splitter, "lastIndex");
    f.getter(f.matched, "length");
    let empty = f.text("");
    for value in [
        Value::Null,
        Value::Object(f.matched),
        Value::Undefined,
        empty,
    ] {
        let step = f.start(empty, Value::Undefined);
        let step = f.construct(step, "y");
        let exec = f.call(step, f.splitter, &[empty]);
        let step = f.pass(exec, value);
        match value {
            Value::Null => f.result(step, &[empty]),
            Value::Object(_) => f.result(step, &[]),
            _ => assert_eq!(complete(step), TYPE_ERROR),
        }
    }
}

/// Reaching the limit stops before the next length or capture getter.
/// Undersized work storage and zero fuel are terminal even after a match.
#[test]
fn limits_and_storage() {
    let mut f = Realm::new("");
    let input = f.text("ab");
    let empty = f.text("");
    f.getter(f.matched, "length");
    f.set(f.matched, "1", Value::Boolean(true));
    f.getter(f.matched, "2");
    for limit in [1, 2, 3] {
        let step = f.start(input, Value::Number(f64::from(limit)));
        let step = f.construct(step, "y");
        let exec = f.call(step, f.splitter, &[input]);
        f.set(f.splitter, "lastIndex", Value::Number(2.0));
        let count = f.heap.slot_count().unwrap();
        let step = f.pass(exec, Value::Object(f.matched));
        let WorkStep::Prepare {
            slots: 2,
            resume: grow,
        } = step
        else {
            panic!("{step:?}")
        };
        let result = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut [Value::Null],
            grow,
            Ok(Value::Undefined),
            check_inert,
        ));
        assert!(matches!(result, Err(Fault::Capacity)));
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(0));
        let denied = ready(resume(
            &Local,
            &mut Budget::new(&policy),
            &mut f.heap,
            &mut [Value::Null; 2],
            grow,
            Ok(Value::Undefined),
            check_inert,
        ));
        assert!(matches!(denied, Err(Fault::Exhausted(Resource::Fuel))));
        assert_eq!(f.heap.slot_count().unwrap(), count);
        if limit == 1 {
            f.result(step, &[empty]);
            continue;
        }
        let step = f.grow(step);
        let length = f.call(step, f.matched, &[]);
        let step = f.pass(length, Value::Number(f64::INFINITY));
        if limit == 2 {
            f.result(step, &[empty, Value::Boolean(true)]);
            continue;
        }
        let step = f.grow(step);
        let second = f.call(step, f.matched, &[]);
        let thrown = Value::Object(f.matched);
        let result = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut f.registers,
            second,
            Err(thrown),
            check_inert,
        ))
        .unwrap();
        assert_eq!(complete(result), BuiltinStep::Throw(thrown));
        assert_eq!(f.heap.slot_count().unwrap(), count);
    }
}

/// A custom exec can move backwards. Resume scanning at its clamped end,
/// and skip all result property reads when the end equals the previous one.
#[test]
fn arbitrary_end_indices() {
    let mut f = Realm::new("y");
    let input = f.text("abc");
    let a = f.text("a");
    let ab = f.text("ab");
    let empty = f.text("");
    f.getter(f.matched, "length");
    let step = f.start(input, Value::Undefined);
    let mut step = f.construct(step, "y");
    for (at, end) in [
        (0, Some(0)),
        (1, Some(2)),
        (2, Some(-1)),
        (0, None),
        (1, None),
        (2, Some(4)),
    ] {
        let exec = f.call(step, f.splitter, &[input]);
        assert_eq!(f.get(f.splitter, "lastIndex"), Value::Number(f64::from(at)));
        if let Some(end) = end {
            f.set(f.splitter, "lastIndex", Value::Number(f64::from(end)));
            let next = f.pass(exec, Value::Object(f.matched));
            step = f.grow(next);
            if end != 0 {
                let length = f.call(step, f.matched, &[]);
                let next = f.pass(length, Value::Number(0.0));
                step = f.grow(next);
            }
        } else {
            step = f.pass(exec, Value::Null);
        }
    }
    f.result(step, &[a, empty, ab, empty]);
}

/// Work growth and repeated intrinsic matching after a guest constructor
/// use bounded native stack space.
#[test]
fn native_exec_after_construction() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut f = Realm::new("y");
            let Value::String(source) = f.text("(x)") else {
                panic!()
            };
            let Value::String(flags) = f.text("y") else {
                panic!()
            };
            let BuiltinStep::Return(Value::Object(id)) = ready(jillclimb_regexp_instance::create(
                &Local,
                &mut f.budget,
                &mut f.heap,
                source,
                flags,
            ))
            .unwrap() else {
                panic!()
            };
            f.splitter = id;
            let x = f.text("x");
            let empty = f.text("");
            let n = 32;
            let subject = f.text(&"x".repeat(n));
            let step = f.start(subject, Value::Undefined);
            let step = f.construct(step, "y");
            let mut expected = [empty, x].repeat(n);
            expected.push(empty);
            f.result(step, &expected);
            assert_eq!(f.get(id, "lastIndex"), Value::Number(32.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Classify a bound species before the flags getter. A rejected target
/// or a zero limit must keep an unobserved primitive spelling private.
#[test]
fn constructor_check_before_flags() {
    let mut f = Realm::new("y");
    let bound = f
        .heap
        .create_bound_function(
            &Local,
            &mut f.budget,
            f.constructor,
            None,
            Value::Undefined,
            &[],
        )
        .unwrap();
    let species = PropertyKey::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
    f.define(f.rx, species, Descriptor::data(Value::Object(bound)));
    f.getter(f.rx, "constructor");
    f.getter(f.rx, "flags");
    f.constructor = bound;
    let count = f.heap.slot_count().unwrap();
    let subject = Value::Number(9837.75);
    for allowed in [false, true] {
        let first = f.start(subject, Value::Number(0.0));
        let ctor = f.call(first, f.rx, &[]);
        let step = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut f.registers,
            ctor,
            Ok(Value::Object(f.rx)),
            |_, _, id| {
                assert_eq!(id, bound);
                Ok(allowed)
            },
        ))
        .unwrap();
        assert_eq!(count, f.heap.slot_count().unwrap());
        if !allowed {
            assert_eq!(complete(step), TYPE_ERROR);
            continue;
        }
        let flags = f.call(step, f.rx, &[]);
        let y = f.text("y");
        let step = f.pass(flags, y);
        let step = f.construct(step, "y");
        f.result(step, &[]);
        assert_eq!(f.heap.slot_count().unwrap(), count + 1);
    }
    assert!(
        f.heap
            .find(&Local, &mut f.budget, &b"9837.75".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Only the issuing heap may use the returned splitter and reset its index.
#[test]
fn peer_split() {
    let pair = || {
        let mut f = Realm::new("y");
        f.set(f.splitter, "lastIndex", Value::Number(7.0));
        let input = f.text("ab");
        let WorkStep::Run(CallStep::Forward { resume, .. }) = f.start(input, Value::Undefined)
        else {
            panic!()
        };
        (f, resume)
    };
    let (mut a, after) = pair();
    let (mut b, own) = pair();
    assert_eq!(a.splitter, b.splitter);
    let splitter = Value::Object(b.splitter);
    for value in [Ok(splitter), Err(Value::Null)] {
        let spent = b.budget.used(Resource::Fuel);
        let result = ready(resume(
            &Local,
            &mut b.budget,
            &mut b.heap,
            &mut b.registers,
            after,
            value,
            check_inert,
        ));
        let charged = b.budget.used(Resource::Fuel);
        assert_eq!(b.get(b.splitter, "lastIndex"), Value::Number(7.0));
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(charged, spent);
    }
    for (r, pending) in [(&mut a, after), (&mut b, own)] {
        assert!(matches!(
            r.pass(pending, splitter),
            WorkStep::Run(CallStep::Call { .. })
        ));
        assert_eq!(r.get(r.splitter, "lastIndex"), Value::Number(0.0));
    }
}
