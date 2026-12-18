//! Observable regular expression protocols through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: String) {
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Native split preserves the receiver and creates own captures.
/// A zero limit still validates the flags of the sticky clone.
#[test]
fn intrinsic_split() {
    check(String::from(include_str!("cases/intrinsic_split.js")));
}

/// Hooks run on the sticky clone and can observe or change later getters.
/// Reaching the limit prevents reading any subsequent capture.
#[test]
fn guest_exec_split() {
    check(String::from(include_str!("cases/guest_exec_split.js")));
}

/// A getter can nest replace, flattening and another split while captures are
/// pending. Their sign of zero and object identity survive without coercion.
#[test]
fn nested_raw_captures() {
    check(String::from(include_str!("cases/nested_raw_captures.js")));
}

/// Nested guest splitters preserve each suspended capture window on a
/// small native stack. A stricter frame limit cannot be caught by JS.
#[test]
fn nested_split() {
    use jillclimb::{ExecutionError, Fault, Limit, Resource};
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = include_str!("cases/nested_split.js");
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
                Value::Boolean(true)
            );
            policy.set(Resource::Frames, Limit::Finite(20));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A guest species and limit conversion can lead directly into native
/// matching. The scan must observe the conversion and fit on a small stack.
#[test]
fn split_with_branded_species() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(String::from(include_str!(
                "cases/split_with_branded_species.js"
            )));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A guest or bound proper constructor receives the original receiver and
/// exact sticky spelling. An arrow must fail before reading flags.
#[test]
fn split_checks_constructor_kind() {
    check(String::from(include_str!(
        "cases/split_checks_constructor_kind.js"
    )));
}

/// Inherited proxies see the original receiver. Internal property access
/// keeps working after the guest replaces the public Reflect methods.
#[test]
fn split_through_proxies() {
    check(String::from(include_str!("cases/split_through_proxies.js")));
}

/// A failed index write stops before exec. A revoked splitter is usable
/// only when the limit precludes all further observations.
#[test]
fn split_with_rejected_writes_and_revocation() {
    check(String::from(include_str!(
        "cases/split_with_rejected_writes_and_revocation.js"
    )));
}

/// An aliased match result stays live throughout collection. Overlapping
/// matches still perform the ordered reads and repeated named conversions.
#[test]
fn replace_with_guest_exec() {
    check(String::from(include_str!(
        "cases/replace_with_guest_exec.js"
    )));
}

/// A custom exec cannot bypass work storage limits by declaring an
/// huge capture list. The turn waits for memory outside the guest catch.
#[test]
fn replacement_storage_limit() {
    use jillclimb::{Limit, Resource};
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(8 * 1024 * 1024));
    let source = include_str!("cases/replacement_storage_limit.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(jillclimb_host::poll(realm.execute(&code)).is_pending());
}

/// An iterator copies lastIndex after species construction. Empty results
/// advance across both UTF-16 units under v, with no eager exec.
#[test]
fn guest_match_all() {
    check(String::from(include_str!("cases/guest_match_all.js")));
}

/// Native search restores the original index by identity. A global match
/// publishes its last capture, which survives misses and a refused write.
#[test]
fn native_match_history() {
    check(String::from(include_str!("cases/native_match_history.js")));
}

/// Repeated named reads use the same wrapper for primitive groups. The
/// frame retains it across the intervening value conversion and growth.
#[test]
fn primitive_groups_receiver() {
    check(String::from(include_str!(
        "cases/primitive_groups_receiver.js"
    )));
}

/// A named substitution on an exec override reads the literal key even
/// if that key is an array index and there are no numbered captures.
#[test]
fn numeric_named_substitution() {
    check(String::from(include_str!(
        "cases/numeric_named_substitution.js"
    )));
}

/// A split can resume after a nested replacement. The saved counts and
/// offsets reflect guest coercions of Infinity, a fraction and negative zero.
#[test]
fn split_and_replace_positions() {
    check(String::from(include_str!(
        "cases/split_and_replace_positions.js"
    )));
}

/// Primitive groups expose one wrapper to inherited proxy traps.
/// The template supplies an unstored name containing a lone surrogate.
#[test]
fn intercepted_primitive_groups() {
    check(String::from(include_str!(
        "cases/intercepted_primitive_groups.js"
    )));
}

/// Each named substitution performs a fresh protected read. A revoked
/// proxy fails on the next reference, and typed indices follow exotic Get.
#[test]
fn exotic_named_groups() {
    check(String::from(include_str!("cases/exotic_named_groups.js")));
}
