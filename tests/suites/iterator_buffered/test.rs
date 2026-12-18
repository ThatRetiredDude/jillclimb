//! Check buffered iteration through compilation, execution and snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value, compile,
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
    .unwrap_or_else(|e| panic!("compile {source}: {e}"))
}

fn check(source: &str) {
    let code = program(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Full and partial chunks, overlapping windows and width-one rows
/// are fresh arrays. Changing a row cannot alter private history.
#[test]
fn rows() {
    check(include_str!("cases/rows.js"));
}
/// Width and window policy never coerce. Validation closes the source
/// before reading next and takes precedence over an abrupt close.
#[test]
fn argument_domains() {
    check(include_str!("cases/argument_domains.js"));
}

/// The largest width must work on a short sequence under finite memory.
/// Final partial yields and empty input do not close or re-read a done iterator.
#[test]
fn undersized() {
    check(include_str!("cases/undersized.js"));
}

/// Each helper captures next once. Early return completes before calling
/// the source. Return after yielding keeps the helper busy while closing.
#[test]
fn capture_and_close() {
    check(include_str!("cases/capture_and_close.js"));
}

/// A failed next, done or value discards any partial row without closing.
/// Invalid next and return methods fail at use and leave the helper complete.
#[test]
fn abrupt_steps() {
    check(include_str!("cases/abrupt_steps.js"));
}
/// Proxy traps observe the original receiver, getter order, and an
/// executing helper. Replacing Reflect.get cannot redirect these reads.
#[test]
fn protected_reads() {
    check(include_str!("cases/protected_reads.js"));
}

/// Restoring preserves history across block rotations, aliases, captured
/// next methods, completion and spent fuel under both snapshot encodings.
#[test]
fn snapshot() {
    let setup = program(include_str!("cases/snapshot.js"));
    let resume = program(include_str!("cases/snapshot_2.js"));
    check_restore(&setup, &resume);
}

/// After a suspended inner iterator finishes, the next window retains its
/// aliases. Join preserves its conversion error through both failing closes.
#[test]
fn join_closes_restored_inner_and_window_in_order() {
    let setup = program(include_str!(
        "cases/join_closes_restored_inner_and_window_in_order.js"
    ));
    let resume = program(include_str!(
        "cases/join_closes_restored_inner_and_window_in_order_2.js"
    ));
    check_restore(&setup, &resume);
}

fn check_restore(setup: &Program<Vec<u8>>, resume: &Program<Vec<u8>>) {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            assert_eq!(run(original.execute(setup)).unwrap(), Value::Boolean(true));
            let mut output = Output::new(encoding);
            let checkpoint = original.snapshot(&mut output).unwrap();
            assert_eq!(run(original.execute(resume)).unwrap(), Value::Boolean(true));
            let used = original
                .snapshot(&mut Output::new(encoding))
                .unwrap()
                .budget()
                .used(Resource::Fuel);
            for fuel in [used, used.checked_sub(1).unwrap()] {
                let mut ceiling = policy.clone();
                ceiling.set(Resource::Fuel, Limit::Finite(fuel));
                let restored = run(Realm::restore(
                    &Local,
                    &ceiling,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap();
                if fuel == used {
                    assert_eq!(run(restored.execute(resume)).unwrap(), Value::Boolean(true));
                    let final_state = restored.snapshot(&mut Output::new(encoding)).unwrap();
                    assert_eq!(used, final_state.budget().used(Resource::Fuel));
                } else {
                    assert!(jillclimb_host::poll(restored.execute(resume)).is_pending());
                }
            }
        }
    }
}

/// Nested stepping and closing stay on the metered VM stack.
/// Re-enabling only the frame quota yields an uncatchable exhaustion.
#[test]
fn nesting() {
    let source = include_str!("cases/nesting.js");
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || check(source))
        .unwrap()
        .join()
        .unwrap();
    let code = program(source);
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}
