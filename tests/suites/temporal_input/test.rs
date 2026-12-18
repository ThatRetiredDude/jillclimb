//! Operand conversion and field merging through the public interpreter API.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, compile};
use jillclimb_host::{Local, run};
use jillclimb_temporal_test::check;

/// The grammar and target class determine which annotations apply.
/// Year-month and month-day strings choose canonical reference dates.
#[test]
fn strings() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/strings.js"),
        include_str!("cases/strings_2.js"),
        include_str!("cases/strings_3.js"),
        include_str!("cases/strings_4.js"),
        include_str!("cases/strings_5.js"),
        include_str!("cases/strings_6.js"),
        include_str!("cases/strings_7.js"),
        include_str!("cases/strings_8.js"),
        include_str!("cases/strings_9.js"),
        include_str!("cases/strings_10.js"),
        include_str!("cases/strings_11.js"),
        include_str!("cases/strings_12.js"),
    ] {
        check(&realm, script);
    }
}

/// Comparing offsets checks the unadjusted day. UTC and fixed-offset
/// conversions that first balance the input retain both exact endpoints.
#[test]
fn offset_date_limit() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/offset_date_limit.js"));
    for operation in [
        include_str!("cases/offset_date_limit_2.js"),
        include_str!("cases/offset_date_limit_3.js"),
        include_str!("cases/offset_date_limit_4.js"),
        include_str!("cases/offset_date_limit_5.js"),
    ] {
        check(
            &realm,
            &format!(
                include_str!("cases/offset_date_limit.js.in"),
                operation = operation
            ),
        );
    }
}

/// Branded copies bypass individual field getters in the specified
/// conversions. Copies and comparisons remain independent of expando state.
#[test]
fn brands_and_ordering() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/brands_and_ordering.js"),
        include_str!("cases/brands_and_ordering_2.js"),
        include_str!("cases/brands_and_ordering_3.js"),
        include_str!("cases/brands_and_ordering_4.js"),
        include_str!("cases/brands_and_ordering_5.js"),
        include_str!("cases/brands_and_ordering_6.js"),
        include_str!("cases/brands_and_ordering_7.js"),
        include_str!("cases/brands_and_ordering_8.js"),
        include_str!("cases/brands_and_ordering_9.js"),
    ] {
        check(&realm, script);
    }
}

/// Legacy US names retain their case and share their city's primary
/// identifier and historical offsets, including local mean time.
#[test]
fn legacy_city_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, include_str!("cases/legacy_city_links.js"));
    }
}

/// Updates merge coupled calendar fields and retain omitted clock fields.
/// The source instance remains unchanged.
#[test]
fn property_bags() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/property_bags.js"),
        include_str!("cases/property_bags_2.js"),
        include_str!("cases/property_bags_3.js"),
        include_str!("cases/property_bags_4.js"),
        include_str!("cases/property_bags_5.js"),
        include_str!("cases/property_bags_6.js"),
        include_str!("cases/property_bags_7.js"),
        include_str!("cases/property_bags_8.js"),
        include_str!("cases/property_bags_9.js"),
        include_str!("cases/property_bags_10.js"),
    ] {
        check(&realm, script);
    }
}

/// Field getters run alphabetically and each conversion completes before
/// the next read. Options are observable even on an otherwise direct copy.
#[test]
fn field_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/field_order.js"));
    check(&realm, include_str!("cases/field_order_2.js"));
    check(&realm, include_str!("cases/field_order_3.js"));
    check(&realm, include_str!("cases/field_order_4.js"));
}

/// Errors intrinsic to a supplied field interrupt the next read.
/// Missing fields and date inconsistencies are resolved after the options.
#[test]
fn error_order() {
    let realm = Realm::new(&Local, &Policy::default());
    for (expr, expected) in [
        (
            include_str!("cases/error_order.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_3.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_4.js"),
            include_str!("cases/error_order_5.js"),
        ),
        (
            include_str!("cases/error_order_6.js"),
            include_str!("cases/error_order_7.js"),
        ),
        (
            include_str!("cases/error_order_8.js"),
            include_str!("cases/error_order_7.js"),
        ),
        (
            include_str!("cases/error_order_9.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_10.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_11.js"),
            include_str!("cases/error_order_5.js"),
        ),
        (
            include_str!("cases/error_order_12.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_13.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_14.js"),
            include_str!("cases/error_order_5.js"),
        ),
        (
            include_str!("cases/error_order_15.js"),
            include_str!("cases/error_order_2.js"),
        ),
        (
            include_str!("cases/error_order_16.js"),
            include_str!("cases/error_order_5.js"),
        ),
        (
            include_str!("cases/error_order_17.js"),
            include_str!("cases/error_order_5.js"),
        ),
        (
            include_str!("cases/error_order_18.js"),
            include_str!("cases/error_order_2.js"),
        ),
    ] {
        check(
            &realm,
            &format!(
                include_str!("cases/error_order.js.in"),
                expr = expr,
                expected = expected
            ),
        );
    }
}

/// Deeply nested field reads share one native stack. Quota exhaustion
/// bypasses guest exception handlers in either preset.
#[test]
fn nested_fields() {
    let script = include_str!("cases/nested_fields.js");
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            check(&Realm::new(&Local, &Policy::permissive()), script);
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(4));
                let realm = Realm::new(&Local, &policy);
                let program =
                    run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
