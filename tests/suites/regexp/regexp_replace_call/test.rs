#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_replace_call::Resume;
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Run {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    registers: Vec<Value>,
    callee: ObjectId,
}

impl Run {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 48, 256)).unwrap();
        let callee = heap.intrinsic(Intrinsic::Number).unwrap();
        Self {
            heap,
            budget,
            registers: Vec::new(),
            callee,
        }
    }

    fn string(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn object(&mut self) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, descriptor: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
    }

    fn property(&mut self, id: ObjectId, key: &str, value: Option<Value>) {
        let key = PropertyKey::String(self.heap.intern_str(&Local, &mut self.budget, key).unwrap());
        let descriptor = if let Some(value) = value {
            Descriptor::data(value)
        } else {
            Descriptor {
                kind: Kind::Accessor {
                    get: Some(self.callee),
                    set: Some(self.callee),
                },
                configurable: true,
                enumerable: true,
            }
        };
        self.define(id, key, descriptor);
    }

    fn operand(&mut self) -> ObjectId {
        let id = self.object();
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        self.define(id, key, Descriptor::data(Value::Object(self.callee)));
        id
    }

    fn start(&mut self, id: ObjectId, input: Value, replacement: Value) -> WorkStep<Resume> {
        let args = [input, replacement];
        let call = Call {
            receiver: Value::Object(id),
            args: &args,
            new_target: None,
        };
        ready(jillclimb_regexp_replace_call::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            call,
        ))
        .unwrap()
    }

    fn send(&mut self, resume: Resume, result: Result<Value, Value>) -> WorkStep<Resume> {
        ready(core::pin::pin!(jillclimb_regexp_replace_call::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.registers,
            resume,
            result,
        )))
        .unwrap()
    }

    fn run(&mut self, mut step: WorkStep<Resume>) -> CallStep<Resume> {
        loop {
            match step {
                WorkStep::Run(step) => return step,
                WorkStep::Prepare { slots, resume } => {
                    assert!(slots > self.registers.len());
                    self.registers.resize(slots, Value::Undefined);
                    step = self.send(resume, Ok(Value::Undefined));
                }
            }
        }
    }

    fn reply(
        &mut self,
        step: WorkStep<Resume>,
        this: ObjectId,
        argv: &[Value],
        value: Value,
    ) -> WorkStep<Resume> {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = self.run(step)
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.callee);
        assert_eq!(receiver, Value::Object(this));
        assert_eq!(args.as_ref(), argv);
        self.send(resume, Ok(value))
    }
}

/// The collection pass observes flags and empty matches before any
/// replacement. Reused result identities stay live and backwards results
/// still execute all getters even when they contribute no output.
#[test]
fn observable_sequence() {
    let r = Run::new(&Policy::default());
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || observe(r))
        .unwrap()
        .join()
        .unwrap();
}

fn observe(mut r: Run) {
    let object = r.object();
    let subject = r.operand();
    let template = r.operand();
    let result = r.object();
    let groups = r.object();
    for key in ["flags", "lastIndex", "exec"] {
        r.property(object, key, None)
    }
    r.property(result, "0", None);
    r.property(result, "length", Some(Value::Number(2.0)));
    r.property(result, "index", Some(Value::Number(2.0)));
    r.property(result, "1", Some(Value::Number(9.0)));
    r.property(result, "groups", Some(Value::Object(groups)));
    r.property(groups, "x", None);
    let input = r.string("🐛b");
    let pattern = r.string("$1:$<x>");
    let flags = r.string("vg");
    let empty = r.string("");
    let matched = r.string("b");
    let hint = r.string("string");
    let mut step = r.start(object, Value::Object(subject), Value::Object(template));
    step = r.reply(step, subject, &[hint], input);
    step = r.reply(step, template, &[hint], pattern);
    step = r.reply(step, object, &[], flags);
    step = r.reply(step, object, &[Value::Number(0.0)], Value::Boolean(false));
    for word in [empty, matched] {
        step = r.reply(step, object, &[], Value::Object(r.callee));
        step = r.reply(step, object, &[input], Value::Object(result));
        step = r.reply(step, result, &[], word);
        if word == empty {
            step = r.reply(step, object, &[], Value::Number(0.0));
            step = r.reply(step, object, &[Value::Number(2.0)], Value::Undefined);
        }
    }
    step = r.reply(step, object, &[], Value::Object(r.callee));
    r.property(result, "1", Some(Value::Number(7.0)));
    step = r.reply(step, object, &[input], Value::Null);
    for v in [true, false] {
        step = r.reply(step, result, &[], matched);
        step = r.reply(step, groups, &[], Value::Boolean(v));
    }
    let CallStep::Complete(BuiltinStep::Return(value)) = r.run(step) else {
        panic!()
    };
    assert_eq!(value, r.string("🐛7:true"));
}

/// A custom exec must return an object or null. Getter throws and
/// invalid work capacities cannot reach any capture or replacer.
#[test]
fn abrupt_exec() {
    let mut r = Run::new(&Policy::permissive());
    let object = r.object();
    r.property(object, "flags", None);
    r.property(object, "exec", None);
    let slots = r.heap.slot_count().unwrap();
    let input = Value::Number(178_905.0);
    let step = r.start(object, input, Value::Number(12_345.0));
    let step = r.reply(step, object, &[], Value::Number(12_346.0));
    let CallStep::Call { resume, .. } = r.run(step) else {
        panic!()
    };
    let step = r.send(resume, Err(Value::Object(object)));
    assert!(
        matches!(r.run(step),CallStep::Complete(BuiltinStep::Throw(Value::Object(id))) if id==object)
    );
    assert_eq!(r.heap.slot_count().unwrap(), slots);
    let step = r.send(resume, Ok(Value::Object(r.callee)));
    let CallStep::Call { resume, args, .. } = r.run(step) else {
        panic!()
    };
    assert_eq!(args.as_ref(), &[r.string("178905")]);
    let step = r.send(resume, Ok(Value::Undefined));
    assert!(matches!(
        r.run(step),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let WorkStep::Prepare { slots: 1, resume } = r.send(resume, Ok(Value::Object(object))) else {
        panic!()
    };
    assert!(matches!(
        ready(jillclimb_regexp_replace_call::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut [],
            resume,
            Ok(Value::Undefined)
        )),
        Err(Fault::Capacity)
    ));
}
/// Branded matching uses one frame window. One hundred resumptions
/// retain the subject and original positions on a small native stack.
#[test]
fn branded_callbacks() {
    let mut r = Run::new(&Policy::permissive());
    let Value::String(source) = r.string("1") else {
        panic!()
    };
    let Value::String(flags) = r.string("g") else {
        panic!()
    };
    let BuiltinStep::Return(Value::Object(id)) = ready(jillclimb_regexp_instance::create(
        &Local,
        &mut r.budget,
        &mut r.heap,
        source,
        flags,
    ))
    .unwrap() else {
        panic!()
    };
    let input = r.string(&"1".repeat(100));
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut step = r.start(id, input, Value::Object(r.callee));
            assert!(matches!(step, WorkStep::Prepare { slots: 303, .. }));
            for i in 0..100 {
                let CallStep::Forward {
                    callee,
                    receiver: Value::Undefined,
                    new_target: None,
                    args: Source::Registers { first, count },
                    resume,
                } = r.run(step)
                else {
                    panic!()
                };
                assert_eq!(callee, r.callee);
                assert_eq!(
                    &r.registers[first..first + count],
                    &[Value::String(source), Value::Number(f64::from(i)), input]
                );
                step = r.send(resume, Ok(Value::Number(7.0)));
            }
            let CallStep::Complete(BuiltinStep::Return(Value::String(id))) = r.run(step) else {
                panic!()
            };
            assert_eq!(r.heap.string(id).unwrap(), &[55; 100]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A flags getter cannot reset the same-numbered receiver on another heap.
#[test]
fn peer_getter() {
    let fixture = || {
        let mut r = Run::new(&Policy::default());
        let object = r.object();
        r.property(object, "flags", None);
        r.property(object, "exec", None);
        r.property(object, "lastIndex", Some(Value::Number(7.0)));
        let flags = r.string("g");
        let step = r.start(object, flags, flags);
        let CallStep::Call { resume, .. } = r.run(step) else {
            panic!()
        };
        (r, object, flags, resume)
    };
    let (mut a, id, flags, resume) = fixture();
    let (mut b, peer, _, own) = fixture();
    assert_eq!(id, peer);
    let key = PropertyKey::String(
        b.heap
            .intern_str(&Local, &mut b.budget, "lastIndex")
            .unwrap(),
    );
    for reply in [Ok(flags), Err(Value::Null)] {
        let spent = b.budget.used(Resource::Fuel);
        let result = ready(jillclimb_regexp_replace_call::resume(
            &Local,
            &mut b.budget,
            &mut b.heap,
            &mut b.registers,
            resume,
            reply,
        ));
        let charged = b.budget.used(Resource::Fuel);
        let Kind::Data { value, .. } = b
            .heap
            .own(&Local, &mut b.budget, peer, key)
            .unwrap()
            .unwrap()
            .kind
        else {
            panic!()
        };
        assert_eq!(value, Value::Number(7.0));
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(charged, spent);
    }
    for (r, pending) in [(&mut a, resume), (&mut b, own)] {
        let step = r.send(pending, Ok(flags));
        assert!(matches!(r.run(step), CallStep::Call { .. }));
    }
}
