#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Limit, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let value = run(Realm::new(&Local, &policy).execute(&program)).unwrap();
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Zero depth still skips outer holes, and only arrays are flattened.
/// Positive fractional depth truncates and undefined defaults to one.
#[test]
fn depths_and_holes() {
    check(include_str!("cases/depths_and_holes.js"));
}

/// The outer length precedes depth coercion. An inherited getter can
/// change the values that are read when traversal returns to its parent.
#[test]
fn live_parent() {
    check(include_str!("cases/live_parent.js"));
}

/// A custom species target sees only own data definitions. Nested
/// arrays never need a constructor, and no result length is assigned.
#[test]
fn species_once() {
    check(include_str!("cases/species_once.js"));
}

/// Nested throws preserve earlier visible writes to a chosen target.
/// Invalid depth conversion precedes construction even on empty input.
#[test]
fn guest_errors() {
    check(include_str!("cases/guest_errors.js"));
}

/// The metered work window holds thousands of parent cursors on a
/// small native stack. Guest catch cannot intercept fuel exhaustion.
#[test]
fn deep_and_cyclic() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("cases/deep_and_cyclic.js"));
            let mut limited = Policy::permissive();
            limited.set(Resource::Fuel, Limit::Finite(1_000_000));
            let source = include_str!("cases/deep_and_cyclic_2.js");
            let program =
                run(compile(&Local, source, CompileOptions::default(), &limited)).unwrap();
            assert!(
                jillclimb_host::poll(Realm::new(&Local, &limited).execute(&program)).is_pending()
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A species can return the receiver itself. Intercepted writes then
/// change the next parent read, but cannot extend its captured range.
#[test]
fn writes_are_visible_through_aliases() {
    check(include_str!("cases/writes_are_visible_through_aliases.js"));
}

/// Only root elements are mapped. Proxy length conversion precedes live
/// presence tests, and a successful `HasProperty` requires a fresh Get.
#[test]
fn mapped_child_intercepts_reads() {
    check(include_str!("cases/mapped_child_intercepts_reads.js"));
}

/// `IsArray` throws on a revoked proxy only at positive remaining depth.
/// No array brand check occurs on a leaf or before the mapper.
#[test]
fn revoked_elements() {
    check(include_str!("cases/revoked_elements.js"));
}

/// Inner getters can fill a hole and extend the child. Only positions
/// inside the original child length count, even when a getter returns itself.
#[test]
fn flatten_once_after_callback() {
    check(include_str!("cases/flatten_once_after_callback.js"));
}

/// Invalid mappers fail before species lookup. A rejected definition
/// terminates immediately and leaves earlier guest-visible effects intact.
#[test]
fn mapping_errors() {
    check(include_str!("cases/mapping_errors.js"));
}

/// Generic strings are boxed once and read as UTF-16 code units. A typed
/// array species uses integer-indexed definitions and can run coercion hooks.
#[test]
fn exotic_indices() {
    check(include_str!("cases/exotic_indices.js"));
}

/// Mapping can re-enter through a child getter while each parent window
/// is live. The native stack use is independent of guest call depth.
#[test]
fn nested_mapping() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("cases/nested_mapping.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A resumed parent retains its full array-like length, even beyond the
/// Array length limit. The next getter can still end traversal abruptly.
#[test]
fn wide_parent_length() {
    check(include_str!("cases/wide_parent_length.js"));
}
