#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_regexp_index::Modes;
use jillclimb_regexp_instance::LastIndex;
use jillclimb_regexp_replace::Plan;
use jillclimb_regexp_replace_native::Resume;
use jillclimb_value::{ObjectId, Value};

struct Run {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    object: ObjectId,
    callee: ObjectId,
    registers: Vec<Value>,
    first: Resume,
}

impl Run {
    fn new(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 64, 256)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let proto = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, proto)
            .unwrap();
        let proto = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::RegExpPrototype, proto)
            .unwrap();
        heap.install_regexp(&Local, &mut budget, None).unwrap();
        let callee = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Test)),
                None,
            )
            .unwrap();
        let source = heap.intern_str(&Local, &mut budget, "(?<x>1)|2").unwrap();
        let flags = heap.intern_str(&Local, &mut budget, "dg").unwrap();
        let BuiltinStep::Return(Value::Object(object)) = ready(jillclimb_regexp_instance::create(
            &Local,
            &mut budget,
            &mut heap,
            source,
            flags,
        ))
        .unwrap() else {
            panic!()
        };
        assert!(
            LastIndex::set(&Local, &mut budget, &mut heap, object, Value::Number(77.0)).unwrap()
        );
        let input = Value::Number(121.0);
        let modes = Modes {
            global: true,
            ..Default::default()
        };
        let Some(Plan::Matches(sequence)) = ready(jillclimb_regexp_replace::with_modes(
            &Local,
            &mut budget,
            &mut heap,
            object,
            input,
            Value::Object(callee),
            modes,
        ))
        .unwrap() else {
            panic!()
        };
        let WorkStep::Prepare {
            slots,
            resume: first,
        } = jillclimb_regexp_replace_native::begin::<()>(sequence).unwrap()
        else {
            panic!()
        };
        assert_eq!(slots, 14);
        Self {
            heap,
            budget,
            object,
            callee,
            registers: vec![Value::Undefined; slots],
            first,
        }
    }

    fn send(
        &mut self,
        state: Resume,
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Resume>, Fault<<Local as Host>::Error>> {
        ready(jillclimb_regexp_replace_native::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.registers,
            state,
            result,
        ))
    }

    fn index(&self) -> LastIndex {
        LastIndex::get(
            &Local,
            &mut Budget::new(&Policy::default()),
            &self.heap,
            self.object,
        )
        .unwrap()
    }

    fn text(&self, value: Value) -> String {
        let Value::String(id) = value else { panic!() };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }
}

/// Recompiling and writing the index during a callback cannot change
/// later matches, groups or positions, and the write survives the call.
#[test]
fn frozen_matches() {
    let mut r = Run::new(&Policy::default());
    let mut step = r.send(r.first, Ok(Value::Undefined)).unwrap();
    let mut seen = Vec::new();
    for (i, word) in ["1", "2", "1"].into_iter().enumerate() {
        let WorkStep::Run(CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Registers { first, count },
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, r.callee);
        let [matched, cap, offset, input, Value::Object(group)] = r.registers[first..first + count]
        else {
            panic!()
        };
        assert_eq!(r.text(matched), word);
        assert_eq!(
            cap,
            if word == "1" {
                matched
            } else {
                Value::Undefined
            }
        );
        assert_eq!(offset, Value::Number(f64::from(u32::try_from(i).unwrap())));
        assert_eq!(r.text(input), "121");
        assert_eq!(r.heap.prototype(group).unwrap(), None);
        assert!(!seen.contains(&group));
        seen.push(group);
        if i == 0 {
            let index = r.index();
            assert_eq!(index.value, Value::Number(0.0));
            let source = r.heap.intern_str(&Local, &mut r.budget, "never").unwrap();
            let flags = r.heap.intern_str(&Local, &mut r.budget, "").unwrap();
            assert!(
                r.heap
                    .batch()
                    .commit_recompile(&Local, &mut r.budget, r.object, source, flags)
                    .unwrap()
            );
            assert!(
                LastIndex::set(
                    &Local,
                    &mut r.budget,
                    &mut r.heap,
                    r.object,
                    Value::Number(24.0)
                )
                .unwrap()
            );
        }
        step = r.send(resume, Ok(offset)).unwrap();
    }
    let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(value))) = step else {
        panic!("{step:?}")
    };
    assert_eq!(r.text(value), "012");
    assert_eq!(r.index().value, Value::Number(24.0));
}

/// A bad work window, thrown guest value or Symbol conversion stops
/// immediately. Private output prefixes and subsequent groups stay absent.
#[test]
fn abrupt_completion() {
    let mut r = Run::new(&Policy::permissive());
    let slots = r.heap.slot_count().unwrap();
    // Neither a truncated record nor an extra argument fits the saved plan.
    let required = r.registers.len();
    for size in [2, required - 1, required + 1] {
        r.registers.resize(size, Value::Null);
        assert!(matches!(
            r.send(r.first, Ok(Value::Null)),
            Err(Fault::Capacity)
        ));
        assert!(matches!(
            r.send(r.first, Err(Value::Null)),
            Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
                Value::Null
            ))))
        ));
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        assert_eq!(r.index().value, Value::Number(77.0));
    }
    r.registers.resize(required, Value::Undefined);
    assert!(matches!(
        r.send(r.first, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    let WorkStep::Run(CallStep::Forward { resume, .. }) =
        r.send(r.first, Ok(Value::Undefined)).unwrap()
    else {
        panic!()
    };
    let symbol = r.heap.create_symbol(&Local, &mut r.budget, None).unwrap();
    let slots = r.heap.slot_count().unwrap();
    let thrown = Value::Object(r.callee);
    for (value, expected) in [
        (Err(thrown), BuiltinStep::Throw(thrown)),
        (
            Ok(Value::Symbol(symbol)),
            BuiltinStep::Error(ErrorKind::Type),
        ),
    ] {
        let WorkStep::Run(CallStep::Complete(outcome)) = r.send(resume, value).unwrap() else {
            panic!()
        };
        assert_eq!(outcome, expected);
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}

/// Every fuel cutoff through first-argument production leaves no subject,
/// captures, group or index write until the whole batch commits.
#[test]
fn first_callback_atomicity() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut r = Run::new(&policy);
        let start = r.budget.used(Resource::Fuel);
        let original = r.heap.regexp_history().unwrap();
        r.send(r.first, Ok(Value::Undefined)).unwrap();
        let updated = r.heap.regexp_history().unwrap();
        assert_ne!(original, updated);
        let cost = r.budget.used(Resource::Fuel);
        assert!(cost > start);
        for limit in start..=cost {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let mut r = Run::new(&policy);
            let slots = r.heap.slot_count().unwrap();
            let memory = r.budget.used(Resource::MemoryBytes);
            let step = r.send(r.first, Ok(Value::Undefined));
            assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
            if limit == cost {
                assert_eq!(r.heap.regexp_history().unwrap(), updated);
                assert!(matches!(step, Ok(WorkStep::Run(CallStep::Forward { .. }))));
                assert_eq!(r.index().value, Value::Number(0.0));
            } else {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(r.heap.regexp_history().unwrap(), original);
                assert_eq!(r.index().value, Value::Number(77.0));
                assert_eq!(r.heap.slot_count().unwrap(), slots);
            }
        }
    }
}

/// Equal receiver numbers cannot authorize the first write or a later callback.
#[test]
fn foreign_replacement() {
    let mut a = Run::new(&Policy::default());
    let mut b = Run::new(&Policy::default());
    assert_eq!(a.object, b.object);
    let first = a.first;
    let spent = b.budget.used(Resource::Fuel);
    let result = b.send(first, Ok(Value::Undefined));
    assert_eq!(b.index().value, Value::Number(77.0));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(b.budget.used(Resource::Fuel), spent);
    let WorkStep::Run(CallStep::Forward { resume, .. }) =
        a.send(first, Ok(Value::Undefined)).unwrap()
    else {
        panic!()
    };
    for result in [Ok(Value::Number(4.0)), Err(Value::Null)] {
        assert!(matches!(b.send(resume, result), Err(Fault::InvalidState)));
    }
    assert!(b.registers.iter().all(|value| *value == Value::Undefined));
    assert_eq!(b.budget.used(Resource::Fuel), spent);
    assert!(matches!(
        b.send(b.first, Ok(Value::Undefined)),
        Ok(WorkStep::Run(CallStep::Forward { .. }))
    ));
    assert_eq!(b.index().value, Value::Number(0.0));
}
