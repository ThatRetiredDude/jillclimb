//! Typed callback methods through ordinary guest frames.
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

/// Callbacks receive the original array, chosen receiver and live element.
#[test]
fn visits_and_short_circuits() {
    cases(&[
        include_str!("cases/visits_and_short_circuits.js"),
        include_str!("cases/visits_and_short_circuits_2.js"),
        include_str!("cases/visits_and_short_circuits_3.js"),
        include_str!("cases/visits_and_short_circuits_4.js"),
        include_str!("cases/visits_and_short_circuits_5.js"),
    ]);
}

/// Reverse searches preserve the element read before the predicate ran.
#[test]
fn searches() {
    cases(&[
        include_str!("cases/searches.js"),
        include_str!("cases/searches_2.js"),
    ]);
}

/// Reductions distinguish omitted and explicit undefined initial values.
#[test]
fn reductions() {
    cases(&[
        include_str!("cases/reductions.js"),
        include_str!("cases/reductions_2.js"),
        include_str!("cases/reductions_3.js"),
    ]);
}

/// Captured traversal does not extend on growth or skip positions that
/// become inaccessible. Detached receivers reject new traversals.
#[test]
fn resize_and_detach() {
    cases(&[
        include_str!("cases/resize_and_detach.js"),
        include_str!("cases/resize_and_detach_2.js"),
        include_str!("cases/resize_and_detach_3.js"),
    ]);
}

/// Nested callbacks must stay on the explicit guest stack.
#[test]
fn small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&[include_str!("cases/small_stack.js")]);
        })
        .unwrap()
        .join()
        .unwrap();
}
