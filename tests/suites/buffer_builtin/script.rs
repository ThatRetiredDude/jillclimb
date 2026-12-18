//! Buffer coercions and species construction through public execution.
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

/// Constructing either brand reads length, the maximum property, its
/// value and the new target's prototype in order.
#[test]
fn constructor_order() {
    for ctor in ["ArrayBuffer", "SharedArrayBuffer"] {
        let source = include_str!("script_cases/constructor_order.js.in");
        check(&source.replace("BRAND", ctor));
    }
    check(include_str!("script_cases/constructor_order.js"));
}

/// Numeric conversion can mutate the source. Growth, resize and
/// transfer recheck the live extent and detachment after conversion.
#[test]
fn nested_mutation() {
    check(include_str!("script_cases/nested_mutation.js"));
    check(include_str!("script_cases/nested_mutation_2.js"));
    check(include_str!("script_cases/nested_mutation_3.js"));
}

/// Numeric bounds use the original length. Shrinking or growing at
/// either bound changes the bytes available when copying.
#[test]
fn slice_extent() {
    check(include_str!("script_cases/slice_extent.js"));
    check(include_str!("script_cases/slice_extent_2.js"));
    check(include_str!("script_cases/slice_extent_3.js"));
}

/// A custom result may be larger and prefilled. Shrinking the source
/// during construction must leave the uncopied bytes untouched.
#[test]
fn species_effects() {
    check(include_str!("script_cases/species_effects.js"));
    check(include_str!("script_cases/species_effects_2.js"));
    check(include_str!("script_cases/species_effects_3.js"));
}

/// Species results must have matching slots, enough bytes and distinct
/// backing. An arrow cannot execute as a constructor.
#[test]
fn invalid_species() {
    check(include_str!("script_cases/invalid_species.js"));
    check(include_str!("script_cases/invalid_species_2.js"));
}

/// Nested length conversions use guest frames on a bounded native stack.
#[test]
fn nested_conversions() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("script_cases/nested_conversions.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Proxy-backed options and constructor properties observe the original
/// receiver. A throwing trap must prevent any subsequent reads.
#[test]
fn proxy_reads() {
    check(include_str!("script_cases/proxy_reads.js"));
}

/// A prototype getter may revoke its own proxy. A primitive return
/// requires realm lookup, whereas a returned object is already usable.
#[test]
fn revoked_prototype() {
    for ctor in ["ArrayBuffer", "SharedArrayBuffer"] {
        let source = include_str!("script_cases/revoked_prototype.js.in");
        check(&source.replace("BRAND", ctor));
    }
}

/// A fixed buffer rejects without coercion. For a resizable buffer,
/// `ToIndex` rejects infinity or a negative result before detachment.
#[test]
fn resize_index_errors() {
    check(include_str!("script_cases/resize_index_errors.js"));
}

/// Species selects a destination using the original length. Shrinking
/// away every source byte leaves the destination untouched, but the
/// destination must still fit the entire original request.
#[test]
fn species_removes_source_range() {
    check(include_str!("script_cases/species_removes_source_range.js"));
}
