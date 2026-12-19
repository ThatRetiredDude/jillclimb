#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_match_call::{Resume, begin, resume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

// Leave room for arguments and VM frame state in the 256-byte call step.
const _: () = assert!(size_of::<Resume>() <= 144);

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    hook: ObjectId,
    slots: Vec<Value>,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 80, 160)).unwrap();
        let hook = heap.intrinsic(Intrinsic::String).unwrap();
        Self {
            budget,
            heap,
            hook,
            slots: Vec::new(),
        }
    }

    fn object(&mut self) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn string(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, desc: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc.into())
                .unwrap()
        );
    }

    fn set(&mut self, id: ObjectId, name: &str, value: Value) {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        self.define(id, key, Descriptor::data(value));
    }

    fn access(&mut self, id: ObjectId, name: &str) {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        self.define(
            id,
            key,
            Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Accessor {
                    get: Some(self.hook),
                    set: Some(self.hook),
                },
            },
        );
    }

    fn get(&mut self, id: ObjectId, name: &str) -> Value {
        jillclimb_regexp_instance::read(
            &Local,
            &mut self.budget,
            &self.heap,
            id,
            &name.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn start(&mut self, receiver: Value, input: Value) -> WorkStep<Resume> {
        self.slots.clear();
        let args = [input];
        let call = Call {
            receiver,
            new_target: None,
            args: &args,
        };
        let future = pin!(begin(&Local, &mut self.budget, &mut self.heap, call));
        assert!(size_of_val(future.as_ref().get_ref()) <= 8192);
        ready(future).unwrap()
    }

    fn pass(&mut self, state: Resume, value: Value) -> WorkStep<Resume> {
        let future = pin!(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.slots,
            state,
            Ok(value),
        ));
        assert!(size_of_val(future.as_ref().get_ref()) <= 8192);
        ready(future).unwrap()
    }

    fn checked(&self, step: WorkStep<Resume>, id: ObjectId, expected: &[Value]) -> Resume {
        let WorkStep::Run(CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.hook);
        assert_eq!(receiver, Value::Object(id));
        assert_eq!(args.as_ref(), expected);
        resume
    }

    fn grow(&mut self, step: WorkStep<Resume>) -> WorkStep<Resume> {
        let WorkStep::Prepare { slots, resume } = step else {
            panic!("{step:?}")
        };
        assert_eq!(slots, self.slots.len() + 1);
        self.slots.resize(slots, Value::Undefined);
        self.pass(resume, Value::Undefined)
    }

    fn matcher(&mut self, flags: &str) -> ObjectId {
        let id = self.object();
        let flags = self.string(flags);
        self.set(id, "flags", flags);
        self.set(id, "exec", Value::Object(self.hook));
        id
    }
}

fn complete(step: WorkStep<Resume>) -> BuiltinStep {
    let WorkStep::Run(CallStep::Complete(step)) = step else {
        panic!("{step:?}")
    };
    step
}

fn array(step: WorkStep<Resume>) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = complete(step) else {
        panic!("{step:?}")
    };
    id
}

/// A failed receiver check does not convert the input. Custom non-global
/// matching returns the original object without reading the first capture.
#[test]
fn non_global_hooks() {
    let mut f = Realm::new();
    let input = f.object();
    let primitive = PropertyKey::Symbol(f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    f.define(input, primitive, Descriptor::data(Value::Object(f.hook)));
    let subject = f.string("subject");
    assert_eq!(
        complete(f.start(Value::Null, Value::Object(input))),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let rx = f.matcher("g");
    let hit = f.object();
    f.access(hit, "0");
    f.access(rx, "flags");
    f.access(rx, "lastIndex");
    let hint = f.string("string");
    let step = f.start(Value::Object(rx), Value::Object(input));
    let convert = f.checked(step, input, &[hint]);
    let step = f.pass(convert, subject);
    let flags = f.checked(step, rx, &[]);
    let before = f.heap.slot_count().unwrap();
    let step = f.pass(flags, Value::Number(77_191.56));
    assert_eq!(f.heap.slot_count().unwrap(), before);
    let exec = f.checked(step, rx, &[subject]);
    assert_eq!(
        complete(f.pass(exec, Value::Object(hit))),
        BuiltinStep::Return(Value::Object(hit))
    );
    assert_eq!(
        complete(f.pass(exec, Value::Null)),
        BuiltinStep::Return(Value::Null)
    );
    assert_eq!(
        complete(f.pass(exec, Value::Boolean(false))),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Match).unwrap());
    assert_eq!(
        complete(f.pass(flags, symbol)),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(
        complete(f.pass(convert, symbol)),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Exec and the empty-match cursor are read anew, including after a
/// getter changes the override. The originally observed modes persist.
#[test]
fn global_hook_order() {
    let mut f = Realm::new();
    let input = f.string("🐛!");
    let rx = f.matcher("gv");
    f.access(rx, "lastIndex");
    let hit = f.object();
    f.access(hit, "0");
    let step = f.start(Value::Object(rx), input);
    let reset = f.checked(step, rx, &[Value::Number(0.0)]);
    let step = f.pass(reset, Value::Boolean(false));
    let exec = f.checked(step, rx, &[input]);
    let step = f.pass(exec, Value::Object(hit));
    let whole = f.checked(step, hit, &[]);
    let empty = f.string("");
    f.set(rx, "flags", empty);
    let append = f.pass(whole, empty);
    let step = f.grow(append);
    let read = f.checked(step, rx, &[]);
    let step = f.pass(read, Value::Number(0.7));
    let advance = f.checked(step, rx, &[Value::Number(2.0)]);
    f.access(rx, "exec");
    let step = f.pass(advance, Value::Null);
    let lookup = f.checked(step, rx, &[]);
    let step = f.pass(lookup, Value::Object(f.hook));
    let exec = f.checked(step, rx, &[input]);
    let result = array(f.pass(exec, Value::Null));
    assert_eq!(f.get(result, "length"), Value::Number(1.0));
    assert_eq!(f.get(result, "0"), empty);
    for state in [reset, exec, whole, read, advance, lookup] {
        let thrown = Value::Object(hit);
        let step = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut f.slots,
            state,
            Err(thrown),
        ))
        .unwrap();
        assert_eq!(complete(step), BuiltinStep::Throw(thrown));
    }
}

/// Empty matches can advance to 2^53. Storing coerced spellings in
/// the frame isolates earlier matches from later guest mutations.
#[test]
fn primitive_matches_and_maximum_index() {
    let mut f = Realm::new();
    let rx = f.matcher("ug");
    let input = Value::Number(3_995.0);
    let hit = f.object();
    let mut step = f.start(Value::Object(rx), input);
    let subject = f.string("3995");
    let empty = f.string("");
    for value in [
        Value::Boolean(false),
        Value::Number(-0.0),
        Value::Undefined,
        Value::Null,
        empty,
    ] {
        let exec = f.checked(step, rx, &[subject]);
        f.set(hit, "0", value);
        f.set(rx, "lastIndex", Value::Number(f64::INFINITY));
        let append = f.pass(exec, Value::Object(hit));
        f.set(hit, "0", Value::Object(rx));
        step = f.grow(append);
    }
    assert_eq!(
        f.get(rx, "lastIndex"),
        Value::Number(9_007_199_254_740_992.0)
    );
    let exec = f.checked(step, rx, &[subject]);
    let result = array(f.pass(exec, Value::Null));
    assert_eq!(f.get(result, "length"), Value::Number(5.0));
    for (i, want) in ["false", "0", "undefined", "null", ""].iter().enumerate() {
        assert_eq!(f.get(result, &i.to_string()), f.string(want));
    }
}

/// Undersized work storage and failed publication leave no result or
/// primitive spelling in the heap. The inclusive boundary can retry.
#[test]
fn failed_work_and_publication() {
    let mut needed = 0;
    for offset in [None, Some(1), Some(0)] {
        let mut policy = Policy::permissive();
        if let Some(offset) = offset {
            policy.set(Resource::Fuel, Limit::Finite(needed - offset));
        }
        let mut f = Realm::with_policy(&policy);
        let rx = f.matcher("g");
        let input = f.string("subject");
        let hit = f.object();
        f.set(hit, "0", Value::Number(917_374.0));
        let step = f.start(Value::Object(rx), input);
        let exec = f.checked(step, rx, &[input]);
        let before = f.heap.slot_count().unwrap();
        let step = f.pass(exec, Value::Object(hit));
        let WorkStep::Prepare {
            slots: 1,
            resume: grow,
        } = step
        else {
            panic!("{step:?}")
        };
        let failed = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut [],
            grow,
            Ok(Value::Undefined),
        ));
        assert!(matches!(failed, Err(Fault::Capacity)));
        let failed = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut [Value::Null],
            grow,
            Ok(Value::Null),
        ));
        assert!(matches!(failed, Err(Fault::InvalidState)));
        let step = f.grow(step);
        let exec = f.checked(step, rx, &[input]);
        let failed = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut [],
            exec,
            Ok(Value::Null),
        ));
        assert!(matches!(failed, Err(Fault::Capacity)));
        assert_eq!(before, f.heap.slot_count().unwrap());
        let result = ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            &mut f.slots,
            exec,
            Ok(Value::Null),
        ));
        if offset.is_none() {
            needed = f.budget.used(Resource::Fuel);
        }
        // Exhaustion is terminal. Inspect without changing the payer;
        // the next trial retries publication with the inclusive limit.
        let mut observer = Budget::new(&Policy::permissive());
        let spelling = f
            .heap
            .find(&Local, &mut observer, &b"917374".map(u16::from))
            .unwrap();
        if offset == Some(1) {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(before, f.heap.slot_count().unwrap());
            assert!(spelling.is_none());
        } else {
            let id = array(result.unwrap());
            let got = jillclimb_regexp_instance::read(
                &Local,
                &mut observer,
                &f.heap,
                id,
                &[u16::from(b'0')],
            )
            .unwrap();
            assert_eq!(got, Value::String(spelling.unwrap()));
        }
    }
}

/// An effectful flags getter can select native collection without
/// being replayed. Native global and single match fit on a small stack.
#[test]
fn native_after_flags() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut f = Realm::new();
            let Value::String(source) = f.string("(?<d>2)") else {
                panic!()
            };
            let Value::String(flags) = f.string("gd") else {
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
            f.access(id, "flags");
            let starts = [("g", 3.0, 0.0), ("d", 2.0, 1.0)];
            for (spelling, count, index) in starts {
                let flags = f.string(spelling);
                let step = f.start(Value::Object(id), Value::Number(262_342.0));
                let read = f.checked(step, id, &[]);
                let result = array(f.pass(read, flags));
                assert_eq!(f.get(id, "lastIndex"), Value::Number(index));
                assert_eq!(f.get(result, "length"), Value::Number(count));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A suspended flags getter cannot start matching on a same-numbered peer.
#[test]
fn peer_match() {
    let pair = || {
        let mut f = Realm::new();
        let id = f.matcher("g");
        f.access(id, "flags");
        f.set(id, "lastIndex", Value::Number(7.0));
        let flags = f.string("g");
        let step = f.start(Value::Object(id), flags);
        let after = f.checked(step, id, &[]);
        (f, id, flags, after)
    };
    let (mut a, id, flags, after) = pair();
    let (mut b, peer, _, own) = pair();
    assert_eq!(id, peer);
    for value in [Ok(flags), Err(Value::Null)] {
        let spent = b.budget.used(Resource::Fuel);
        let result = ready(resume(
            &Local,
            &mut b.budget,
            &mut b.heap,
            &mut b.slots,
            after,
            value,
        ));
        let charged = b.budget.used(Resource::Fuel);
        assert_eq!(b.get(id, "lastIndex"), Value::Number(7.0));
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(charged, spent);
    }
    for (r, pending) in [(&mut a, after), (&mut b, own)] {
        let step = r.pass(pending, flags);
        r.checked(step, id, &[flags]);
        assert_eq!(r.get(id, "lastIndex"), Value::Number(0.0));
    }
}
