//! Restore a graph of Temporal objects using two embedding formats.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const SETUP: &str = include_str!("cases/setup.js");

const CHECK: &str = include_str!("cases/check.js");

/// Restore preserves references, internal slots and derived prototypes.
#[test]
fn restore_slots() {
    let policy = Policy::default();
    let configure = run(compile(&Local, SETUP, CompileOptions::default(), &policy)).unwrap();
    let inspect = run(compile(&Local, CHECK, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&configure)).unwrap(),
            Value::Boolean(true)
        );
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(realm.execute(&inspect)).unwrap(), Value::Boolean(true));
        assert_eq!(
            run(restored.execute(&inspect)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Restoring a timestamp cannot grant clock access or extra execution fuel.
#[test]
fn restore_policy() {
    let policy = Policy::default();
    let plain = run(compile(
        &Local,
        include_str!("cases/restore_policy.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let clock = run(compile(
        &Local,
        include_str!("cases/restore_policy_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&plain)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let mut policy = Policy::permissive();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restored.execute(&clock)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
        policy.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(jillclimb_host::poll(restricted.execute(&plain)).is_pending());
    }
}
