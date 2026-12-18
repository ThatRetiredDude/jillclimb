//! Retained super references through the public compilation and execution APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, Policy, Program, Realm, Value, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn programs(source: &str) -> [Program<Vec<u8>>; 2] {
    let code = program(source);
    let cached = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
        &mut export_cache(&code),
    ))
    .unwrap();
    [code, cached]
}

fn expect(source: &str) {
    let programs = programs(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for code in &programs {
            let realm = Realm::new(&Local, &policy);
            let value =
                run(realm.execute(code)).unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(value, Value::Boolean(true), "{source}");
        }
    }
}

fn expect_resumed(setup: &str, steps: [&str; 2]) {
    let steps = steps.map(program);
    for code in programs(setup) {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for policy in [Policy::default(), Policy::permissive()] {
                let original = Realm::new(&Local, &policy);
                run(original.execute(&code)).unwrap();
                let mut resumed = None;
                for step in &steps {
                    let mut output = Output::new(encoding);
                    let checkpoint = resumed
                        .as_ref()
                        .unwrap_or(&original)
                        .snapshot(&mut output)
                        .unwrap();
                    let restored = run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut output.input(),
                    ))
                    .unwrap();
                    for realm in [&restored, &original] {
                        assert_eq!(run(realm.execute(step)).unwrap(), Value::Boolean(true));
                    }
                    resumed = Some(restored);
                }
            }
        }
    }
}

/// A copied method reads its home's current prototype. Calls, optional
/// calls and accessors all see the actual receiver.
#[test]
fn original_home() {
    expect(include_str!("super_cases/original_home.js"));
    expect(include_str!("super_cases/original_home_2.js"));
}

/// Computed keys evaluate before capturing the base, but conversion can
/// run guest code after capture. A compound write reuses the original key.
#[test]
fn computed_order() {
    expect(include_str!("super_cases/computed_order.js"));
    expect(include_str!("super_cases/computed_order_2.js"));
}

/// An unbound receiver throws before the super key expression. A captured
/// update after binding converts the key just once, for both read and write.
#[test]
fn delayed_receiver() {
    expect(include_str!("super_cases/delayed_receiver.js"));
}

/// Both encodings retain the callee of an escaped arrow and its original
/// home. Only the restored realm observes a subsequent prototype change.
#[test]
fn retained_methods() {
    let setup = program(include_str!("super_cases/retained_methods.js"));
    let read = program(include_str!("super_cases/retained_methods_2.js"));
    let modify = program(include_str!("super_cases/retained_methods_3.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let policy = Policy::default();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(7.0));
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(restored.execute(&read)).unwrap(), Value::Number(7.0));
        assert_eq!(run(restored.execute(&modify)).unwrap(), Value::Number(24.0));
        assert_eq!(run(realm.execute(&read)).unwrap(), Value::Number(7.0));
    }
}

/// A null base throws before key conversion. A simple assignment still
/// evaluates its RHS, and deleting a super reference throws without a read.
#[test]
fn null_base() {
    expect(include_str!("super_cases/null_base.js"));
    expect(include_str!("super_cases/null_base_2.js"));
}

/// A data write changes the receiver. A rejected write throws only for
/// strict references, and a setter on the receiver does not intercept it.
#[test]
fn own_writes() {
    expect(include_str!("super_cases/own_writes.js"));
}

/// Symbol keys, updates, short-circuiting and destructuring keep the
/// captured receiver intact through nested continuations.
#[test]
fn assignments() {
    expect(include_str!("super_cases/assignments.js"));
}

/// A null superclass and a superclass with a null prototype give the
/// instance prototypes the same parent. Only the latter inherits the
/// superclass constructor, even after restore and prototype replacement.
#[test]
fn null_superclass_and_null_prototype() {
    expect_resumed(
        include_str!("super_cases/null_superclass_and_null_prototype_setup.js"),
        [
            include_str!("super_cases/null_superclass_and_null_prototype_check.js"),
            include_str!("super_cases/null_superclass_and_null_prototype_check_2.js"),
        ],
    );
}

/// A constructor, instance field and method use the instance prototype
/// as home. Static methods instead use the constructor object.
#[test]
fn class_homes() {
    expect(include_str!("super_cases/class_homes.js"));
}

/// Escaped arrows share a derived constructor's binding before and after
/// restore. A repeated super call constructs the base but cannot replace
/// the receiver or initialize its private field twice.
#[test]
fn retained_derived_receiver() {
    let setup = include_str!("super_cases/retained_derived_receiver_setup.js");
    let bind = include_str!("super_cases/retained_derived_receiver.js");
    let repeat = include_str!("super_cases/retained_derived_receiver_2.js");
    expect_resumed(setup, [bind, repeat]);
}

/// A super target captures the home's prototype after evaluating its key.
/// The default may then suspend before key conversion and the setter call.
#[test]
fn suspended_super_target() {
    let setup = include_str!("super_cases/suspended_super_target_setup.js");
    let capture = include_str!("super_cases/suspended_super_target.js");
    let write = include_str!("super_cases/suspended_super_target_2.js");
    expect_resumed(setup, [capture, write]);
}

/// A private target retains its object and class identity. A brand installed
/// while the default is suspended participates in the eventual write.
#[test]
fn suspended_private_target() {
    let setup = include_str!("super_cases/suspended_private_target_setup.js");
    let capture = include_str!("super_cases/suspended_private_target.js");
    let write = include_str!("super_cases/suspended_private_target_2.js");
    expect_resumed(setup, [capture, write]);
}

/// Prototype hooks cannot observe the internal field list. An abrupt static
/// block skips later initializers and leaves the assignment untouched.
#[test]
fn class_initializer_isolation() {
    expect(include_str!("super_cases/class_initializer_isolation.js"));
}
