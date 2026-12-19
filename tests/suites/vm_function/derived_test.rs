//! Detached replies to derived field initializers.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Resource, Value, compile};
use jillclimb_bytecode::{FunctionId, FunctionKind};
use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_derived::{Derived, Fields};
use jillclimb_environment::{EnvironmentId, Environments};
use jillclimb_heap::{ClassField, Heap, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::Programs;
use jillclimb_value::PropertyKey;

struct Stop;
impl jillclimb_policy::Cancellation for Stop {
    fn is_cancelled(&self) -> bool {
        true
    }
}

/// Even the final initializer's return or throw belongs to the issuing heap.
#[test]
fn final_initializer() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("derived_cases/final_initializer.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let mut env = Environments::<Local>::new();
    let mut programs = Programs::new();
    let code = run(programs.retain(&Local, &mut budget, &program)).unwrap();
    let functions = || {
        (0..)
            .map(FunctionId)
            .map_while(|id| program.function(id).map(|f| (id.0, f.kind)))
    };
    let class_fn = functions()
        .find(|(_, kind)| *kind == FunctionKind::DerivedClass)
        .unwrap()
        .0;
    let closure = |function| ObjectKind::Function {
        program: code.0,
        function,
        environment: 0,
        home: None,
    };
    run(heap.reserve(&Local, &mut budget, 8, 0)).unwrap();
    let class = heap
        .create_object(&Local, &mut budget, closure(class_fn), None)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    for (index, (function, _)) in functions()
        .filter(|(_, kind)| *kind == FunctionKind::Initializer)
        .enumerate()
    {
        let key = PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
        let mut batch = heap.batch();
        let initializer = batch
            .create_object(&Local, &mut budget, closure(function), None)
            .unwrap();
        batch
            .commit_field(
                &Local,
                &mut budget,
                ClassField {
                    class,
                    key,
                    initializer,
                },
                |ordinal| ordinal as usize == index,
            )
            .unwrap();
    }
    let mut other = Budget::new(&policy);
    let copy = run(heap.duplicate(&Local, &mut other)).unwrap();
    programs.link_heap(&budget, &mut heap).unwrap();
    run(env.reserve(&Local, &mut budget, 1)).unwrap();
    let scope = env
        .nest_derived(&Local, &mut budget, EnvironmentId::GLOBAL, class, class)
        .unwrap();
    // Equal class indices in another registry cannot remove the two
    // initializers or bind this before retrying with the original code.
    let empty = run(compile(
        &Local,
        include_str!("derived_cases/final_initializer_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut peer = Programs::new();
    assert_eq!(run(peer.retain(&Local, &mut budget, &empty)).unwrap(), code);
    assert_eq!(
        empty.function(FunctionId(class_fn)).unwrap().kind,
        FunctionKind::DerivedClass
    );
    let fuel = budget.used(Resource::Fuel);
    let result = Derived::resolve(&Local, &mut budget, &mut heap, &mut env, &peer, scope);
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let d = Derived::resolve(&Local, &mut budget, &mut heap, &mut env, &programs, scope).unwrap();
    let CallStep::Call { resume, .. } = run(d.bind(&Local, &mut budget, object)).unwrap() else {
        panic!("missing initializer")
    };
    let fuel = other.used(Resource::Fuel);
    let CallStep::Call { resume: last, .. } = resume
        .resume(&Local, &mut budget, &heap, Ok(Value::Undefined))
        .unwrap()
    else {
        panic!("missing second initializer")
    };
    for pending in [resume, last] {
        for result in [Ok(Value::Undefined), Err(Value::Object(object))] {
            assert!(matches!(
                pending.resume(&Local, &mut other, &copy, result),
                Err(Fault::InvalidState)
            ));
        }
    }
    assert_eq!(other.used(Resource::Fuel), fuel);
    assert!(matches!(
        last.resume(&Local, &mut budget, &heap, Err(Value::Object(object))),
        Ok(CallStep::Complete(BuiltinStep::Throw(Value::Object(reason)))) if reason == object
    ));
    assert!(matches!(
        last.resume(&Local, &mut budget, &heap, Ok(Value::Undefined)),
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
    ));

    // A peer payer cannot advance or complete a cancelled chain by
    // keeping the original heap, even on a throw or the final reply.
    assert!(budget.poll(&Stop).is_err());
    for pending in [resume, last] {
        for result in [Ok(Value::Undefined), Err(Value::Object(object))] {
            assert!(matches!(
                pending.resume(&Local, &mut other, &heap, result),
                Err(Fault::InvalidState)
            ));
        }
    }
    assert!(matches!(
        Fields::at(&Local, &mut other, &heap, class, object, 0),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), fuel);
}
