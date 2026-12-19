//! Typed array mutations through the public compiler and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let script = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&script)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// The target brand precedes offset coercion. A negative offset fails
/// before detached bounds, but +Infinity must observe source length.
#[test]
fn set_validation_order() {
    check(include_str!("cases/set_validation_order.js"));
}

/// Each element is visible to the next getter. An abrupt conversion
/// preserves the written prefix and suppresses subsequent reads.
#[test]
fn set_interleaves_reads_and_writes() {
    check(include_str!("cases/set_interleaves_reads_and_writes.js"));
}

/// A primitive source is boxed once. Inherited getters observe the
/// same wrapper and each other's mutations.
#[test]
fn set_primitive_receiver() {
    check(include_str!("cases/set_primitive_receiver.js"));
}

/// Set captures length after offset conversion, then converts each value
/// even if a length getter shrinks the view or a prior write detached it.
#[test]
fn set_live_extent() {
    check(include_str!("cases/set_live_extent.js"));
}

/// Typed sources ignore shadowed lengths and preserve overlapping raw
/// bytes. Bounds failures precede Number/BigInt incompatibility.
#[test]
fn set_overlapping_views() {
    check(include_str!("cases/set_overlapping_views.js"));
}

/// Fill clamps negative indices against the original size and clips the
/// range to a smaller current length after all conversions.
#[test]
fn fill_original_indices() {
    check(include_str!("cases/fill_original_indices.js"));
}

/// Fill rechecks even an empty range, while copyWithin only rechecks
/// when the original count was positive.
#[test]
fn empty_ranges_differ() {
    check(include_str!("cases/empty_ranges_differ.js"));
}

/// Shrinking during copyWithin still copies the longest applicable
/// overlapping prefix in the original index space.
#[test]
fn copy_within_resize() {
    check(include_str!("cases/copy_within_resize.js"));
}

/// Deeply nested guest getter calls use explicit resumptions under
/// both quota presets on a small native stack.
#[test]
fn nested_sets() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("cases/nested_sets.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A proxy wrapping a typed array uses its public length and indexed
/// Get traps, without a presence check or iterator lookup.
#[test]
fn set_proxy_source() {
    check(include_str!("cases/set_proxy_source.js"));
}

/// The offset can mutate the original source but cannot replace it
/// through the caller's argument slot.
#[test]
fn set_original_source() {
    check(include_str!("cases/set_original_source.js"));
}
