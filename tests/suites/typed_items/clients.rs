//! A suspended mapper carries its own callback and receiver.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller cannot change or remove a mapper after the first element.
#[test]
fn item_mapping() {
    check(
        include_str!("clients_cases/item_mapping.pass.rs"),
        include_str!("clients_cases/item_mapping.fail.rs"),
    );
    check(
        include_str!("clients_cases/item_mapping.pass.rs"),
        include_str!("clients_cases/item_mapping_2.fail.rs"),
    );
}

/// Neither species construction nor a filter callback can replace the
/// original call's arguments on the next step.
#[test]
fn transform_arguments() {
    check(
        include_str!("clients_cases/transform_arguments.pass.rs"),
        include_str!("clients_cases/transform_arguments.fail.rs"),
    );
}

/// A raw constructor number cannot replace the dispatch check. A
/// resumed factory accepts argument storage, not another call.
#[test]
fn admitted_factory() {
    check(
        include_str!("clients_cases/admitted_factory.pass.rs"),
        include_str!("clients_cases/admitted_factory.fail.rs"),
    );
    check(
        include_str!("clients_cases/admitted_factory_2.pass.rs"),
        include_str!("clients_cases/admitted_factory_2.fail.rs"),
    );
}
