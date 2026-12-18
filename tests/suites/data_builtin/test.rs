//! Data view coercions through public execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let p = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Offset conversion precedes type-specific value conversion. Endianness
/// uses truthiness, without invoking user code. Writes use current bounds.
#[test]
fn numeric_order() {
    check(include_str!("cases/numeric_order.js"));
    check(include_str!("cases/numeric_order_2.js"));
}

/// Bad receivers and failed indices reject before the value is touched.
/// Bounds errors wait until both conversions, even after detachment.
#[test]
fn abrupt_access() {
    check(include_str!("cases/abrupt_access.js"));
}

/// Shrinking can invalidate the whole view or only the selected span.
/// Both rejected writes leave the remaining bytes untouched.
#[test]
fn shrunk_view() {
    check(include_str!("cases/shrunk_view.js"));
}

/// Length is bounded by the size sampled after offset conversion. The
/// constructor checks for later detachment and resize before publication.
#[test]
fn constructor_effects() {
    check(include_str!("cases/constructor_effects.js"));
}

/// The new target's getter runs after length conversion and can still
/// invalidate the proposed view before any new identity is published.
#[test]
fn prototype_effects() {
    check(include_str!("cases/prototype_effects.js"));
}

/// Nested value conversions reuse the guest stack and resume the
/// original access independently of inner writes to the same buffer.
#[test]
fn nested_conversions() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("cases/nested_conversions.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A prototype trap runs after size conversion. Its mutations affect
/// bounds, and revocation blocks fallback to the intrinsic prototype.
#[test]
fn intercepted_prototype() {
    check(include_str!("cases/intercepted_prototype.js"));
    check(include_str!("cases/intercepted_prototype_2.js"));
}

/// A fixed view invalidated during value conversion raises `TypeError` even
/// when the requested element was already past the end of the view.
#[test]
fn invalid_view_precedes_invalid_span() {
    check(include_str!("cases/invalid_view_precedes_invalid_span.js"));
}
