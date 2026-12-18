//! Typed-array transformation effects through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}
/// Map constructs before the first read and coerces each callback
/// result before the next read. The result can alias the source.
#[test]
fn map_order() {
    cases(&[
        include_str!("cases/map_order.js"),
        include_str!("cases/map_order_2.js"),
        include_str!("cases/map_order_3.js"),
    ]);
}

/// Filter retains the pre-callback values and selects its constructor
/// only after every predicate, even if the last one changes the species.
#[test]
fn filter_order() {
    cases(&[
        include_str!("cases/filter_order.js"),
        include_str!("cases/filter_order_2.js"),
        include_str!("cases/filter_order_3.js"),
    ]);
}

/// A captured traversal continues to call the callback for positions
/// that disappear. Writing undefined to a `BigInt` result then throws.
#[test]
fn disappearing_elements() {
    cases(&[
        include_str!("cases/disappearing_elements.js"),
        include_str!("cases/disappearing_elements_2.js"),
        include_str!("cases/disappearing_elements_3.js"),
    ]);
}

/// Bad callbacks reject before construction, map checks its result
/// before calling the mapper, and a filter throw skips construction.
#[test]
fn failed_callbacks_or_construction() {
    cases(&[
        include_str!("cases/failed_callbacks_or_construction.js"),
        include_str!("cases/failed_callbacks_or_construction_2.js"),
        include_str!("cases/failed_callbacks_or_construction_3.js"),
    ]);
}

/// Species lookup retains the original receiver across a get trap,
/// even if the public Reflect method was replaced.
#[test]
fn intercepted_species() {
    cases(&[include_str!("cases/intercepted_species.js")]);
}

/// Nested filters retain independent scratch windows on the guest
/// stack and release the selected values when each filter completes.
#[test]
fn nested_filters() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&[include_str!("cases/nested_filters.js")]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Mapping checks content types before invoking any callback. Once
/// admitted, even an aliased write coerces its result before checking bounds.
#[test]
fn aliased_map_rechecks_bounds_after_conversion() {
    cases(&[
        include_str!("cases/aliased_map_rechecks_bounds_after_conversion.js"),
        include_str!("cases/aliased_map_rechecks_bounds_after_conversion_2.js"),
    ]);
}
