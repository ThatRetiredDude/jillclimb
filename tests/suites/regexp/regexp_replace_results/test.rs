#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_replace_results::Resume;
use jillclimb_regexp_substitute::{Replacement, Subject};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Run {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    registers: Vec<Value>,
    input: StringId,
    result: ObjectId,
    callee: ObjectId,
}

impl Run {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 32, 256)).unwrap();
        let input = heap.intern_str(&Local, &mut budget, "abc").unwrap();
        let result = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let callee = heap.intrinsic(Intrinsic::Number).unwrap();
        Self {
            heap,
            budget,
            registers: vec![Value::Object(result)],
            input,
            result,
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

    fn define(&mut self, id: ObjectId, key: &str, descriptor: Descriptor) {
        let key = PropertyKey::String(self.heap.intern_str(&Local, &mut self.budget, key).unwrap());
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
    }

    fn data(&mut self, key: &str, value: Value) {
        self.define(self.result, key, Descriptor::data(value));
    }

    fn getter(&mut self, id: ObjectId, key: &str) {
        self.define(
            id,
            key,
            Descriptor {
                kind: Kind::Accessor {
                    get: Some(self.callee),
                    set: None,
                },
                configurable: true,
                enumerable: true,
            },
        );
    }

    fn start(&mut self, replacement: Replacement) -> WorkStep<Resume> {
        let count = self.registers.len();
        let subject = Subject {
            input: self.input,
            replacement,
        };
        let WorkStep::Prepare { slots, resume } =
            jillclimb_regexp_replace_results::begin::<()>(subject, count).unwrap()
        else {
            panic!()
        };
        assert!(slots > self.registers.len());
        self.registers.resize(slots, Value::Undefined);
        self.send(resume, Ok(Value::Undefined))
    }

    fn send(&mut self, resume: Resume, value: Result<Value, Value>) -> WorkStep<Resume> {
        ready(jillclimb_regexp_replace_results::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.registers,
            resume,
            value,
        ))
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

    fn get(&mut self, step: WorkStep<Resume>) -> (ObjectId, Resume) {
        let CallStep::Call {
            callee,
            receiver: Value::Object(id),
            args,
            resume,
        } = self.run(step)
        else {
            panic!("{step:?}")
        };
        assert!(args.as_ref().is_empty());
        assert_eq!(callee, self.callee);
        (id, resume)
    }

    fn text(&mut self, step: WorkStep<Resume>) -> String {
        let CallStep::Complete(BuiltinStep::Return(Value::String(id))) = self.run(step) else {
            panic!("{step:?}")
        };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }
}

/// Reading length, match, position, captures and groups can call the
/// guest. The same result may appear twice, even at a backwards position.
#[test]
fn repeated_object() {
    let mut r = Run::new();
    for key in ["0", "length", "index", "1", "groups"] {
        r.getter(r.result, key)
    }
    r.registers.push(Value::Object(r.result));
    let mut step = r.start(Replacement::Function(r.callee));
    for (pos, length, extra) in [(1.9, 3.0, Value::Null), (-1.0, 2.0, Value::Undefined)] {
        for raw in [
            Value::Number(length),
            Value::Number(7.0),
            Value::Number(pos),
            Value::Boolean(true),
            extra,
        ] {
            let (id, pending) = r.get(step);
            assert_eq!(id, r.result);
            step = r.send(pending, Ok(raw));
        }
        let CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            args: Source::Registers { first, count },
            new_target: None,
            resume,
        } = r.run(step)
        else {
            panic!()
        };
        assert_eq!(callee, r.callee);
        let mut expected = vec![r.string("7"), r.string("true")];
        if length > 2.0 {
            expected.push(Value::Undefined)
        }
        expected.extend([Value::Number(pos.floor().max(0.0)), Value::String(r.input)]);
        if !matches!(extra, Value::Undefined) {
            expected.push(extra)
        }
        assert_eq!(&r.registers[first..first + count], expected);
        step = r.send(resume, Ok(Value::Number(length)));
    }
    assert_eq!(r.text(step), "a3c");
}

/// Two named references access the same fresh wrapper for primitive
/// groups. An own property added by its first getter is visible later.
#[test]
fn boxed_groups() {
    let mut r = Run::new();
    r.data("groups", Value::Boolean(false));
    r.data("0", Value::Number(1.0));
    let prototype = r.heap.intrinsic(Intrinsic::BooleanPrototype).unwrap();
    r.getter(prototype, "x");
    let template = r.string("$<x>/$<x>");
    let step = r.start(Replacement::Template(template));
    let (id, resume) = r.get(step);
    assert_eq!(r.heap.kind(id).unwrap(), ObjectKind::Boolean(false));
    r.define(id, "x", Descriptor::data(Value::Number(2.0)));
    let step = r.send(resume, Ok(Value::Number(1.0)));
    assert_eq!(r.text(step), "1/2bc");
}

/// Null groups reject even without references. Earlier converted captures
/// and a numeric match leave no heap slots on a thrown getter.
#[test]
fn private_values() {
    for template in [false, true] {
        let mut r = Run::new();
        r.data("length", Value::Number(2.0));
        r.data("0", Value::Number(7_777.0));
        r.data("1", Value::Number(88_888.0));
        r.getter(r.result, "groups");
        let slots = r.heap.slot_count().unwrap();
        let replacement = if template {
            Replacement::Template(Value::Number(1234.0))
        } else {
            Replacement::Function(r.callee)
        };
        let step = r.start(replacement);
        let (_, pending) = r.get(step);
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        let step = r.send(pending, Err(Value::Null));
        assert!(matches!(
            r.run(step),
            CallStep::Complete(BuiltinStep::Throw(Value::Null))
        ));
        if template {
            let step = r.send(pending, Ok(Value::Null));
            assert!(matches!(
                r.run(step),
                CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
            ));
        }
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}

/// A hostile length must request checked work space. Resuming with a
/// truncated window is a terminal capacity fault before any output.
#[test]
fn huge_length() {
    let mut r = Run::new();
    r.data("length", Value::Number(f64::INFINITY));
    let WorkStep::Prepare { slots, resume } = r.start(Replacement::Template(Value::Null)) else {
        panic!()
    };
    assert!(slots > 9_007_199_254_740_991);
    assert!(matches!(
        ready(jillclimb_regexp_replace_results::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            &mut r.registers,
            resume,
            Ok(Value::Undefined)
        )),
        Err(Fault::Capacity)
    ));
}
/// Repeated named reads resume without accumulating native frames.
/// A primitive group seen only through data reads stays private.
#[test]
fn small_stack() {
    let mut r = Run::new();
    r.data("0", Value::String(r.input));
    r.data("groups", Value::Boolean(false));
    let prototype = r.heap.intrinsic(Intrinsic::BooleanPrototype).unwrap();
    r.getter(prototype, "x");
    ready(r.heap.reserve(&Local, &mut r.budget, 2, 2048)).unwrap();
    let template = r.string(&"$<x>".repeat(256));
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut step = r.start(Replacement::Template(template));
            let mut receiver = None;
            for _ in 0..256 {
                let (id, pending) = r.get(step);
                assert_eq!(*receiver.get_or_insert(id), id);
                step = r.send(pending, Ok(Value::Number(7.0)));
            }
            assert_eq!(r.text(step), "7".repeat(256));
        })
        .unwrap()
        .join()
        .unwrap();

    let mut r = Run::new();
    r.data("0", Value::String(r.input));
    r.data("groups", Value::String(r.input));
    let template = r.string("$<0>$<length>$<2>");
    let slots = r.heap.slot_count().unwrap();
    let step = r.start(Replacement::Template(template));
    assert_eq!(r.text(step), "a3c");
    assert_eq!(r.heap.slot_count().unwrap(), slots + 1);
}
