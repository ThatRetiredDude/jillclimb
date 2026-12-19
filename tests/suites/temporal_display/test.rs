//! Temporal formatting through the public compiler and independent realms.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, compile};
use jillclimb_host::{Local, run};
use jillclimb_temporal_test::check;

/// Every brand uses its original slots for JSON. Supplying an argument or
/// replacing the instance's toString method cannot change the result.
#[test]
fn string_and_json() {
    let realm = Realm::new(&Local, &Policy::default());
    for (args, expected) in [
        (
            include_str!("cases/string_and_json.js"),
            "P1Y2M3W4DT5H6M7.008009001S",
        ),
        (
            include_str!("cases/string_and_json_2.js"),
            "1969-12-31T23:59:59.999999999Z",
        ),
        (include_str!("cases/string_and_json_3.js"), "-000001-01-01"),
        (include_str!("cases/string_and_json_4.js"), "12:34:56.78"),
        (
            include_str!("cases/string_and_json_5.js"),
            "+010000-02-03T04:05:00",
        ),
        (
            include_str!("cases/string_and_json_6.js"),
            "1999-12-20[u-ca=gregory]",
        ),
        (include_str!("cases/string_and_json_7.js"), "02-29"),
        (
            include_str!("cases/string_and_json_8.js"),
            "1970-01-01T07:15:00+07:15[+07:15]",
        ),
    ] {
        let script = format!(
            include_str!("cases/string_and_json.js.in"),
            args = args,
            expected = expected
        );
        check(&realm, &script);
    }
}

/// Rounding precedes wall-time and offset lookup. A carry may change the
/// day or cross a daylight saving transition.
#[test]
fn rounding() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/rounding.js"),
        include_str!("cases/rounding_2.js"),
        include_str!("cases/rounding_3.js"),
        include_str!("cases/rounding_4.js"),
        include_str!("cases/rounding_5.js"),
        include_str!("cases/rounding_6.js"),
        include_str!("cases/rounding_7.js"),
        include_str!("cases/rounding_8.js"),
    ] {
        check(&realm, script);
    }
}

/// Full precision preserves unbalanced duration fields even when nine
/// digits are requested. Reduced precision balances before formatting.
#[test]
fn duration_precision() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/duration_precision.js"));
    check(&realm, include_str!("cases/duration_precision_2.js"));
}

/// Getters and their string conversions occur in alphabetical order.
/// A getter can modify options that have not yet been read.
#[test]
fn option_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/option_order.js"));
    check(&realm, include_str!("cases/option_order_2.js"));
}

/// Zone getters run after recognized unit names, even when the category
/// will be rejected. Unknown names stop the read before any zone access.
#[test]
fn validation_order() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        include_str!("cases/validation_order.js"),
        include_str!("cases/validation_order_2.js"),
        include_str!("cases/validation_order_3.js"),
        include_str!("cases/validation_order_4.js"),
        include_str!("cases/validation_order_5.js"),
        include_str!("cases/validation_order_6.js"),
        include_str!("cases/validation_order_7.js"),
    ] {
        check(&realm, script);
    }
}

/// Fraction digits require a Number or text 'auto'. Coercing an object
/// to a number or undefined cannot create an optional numeric argument.
#[test]
fn invalid_options() {
    let realm = Realm::new(&Local, &Policy::default());
    for (constructor, options, error) in [
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_2.raw.js"),
            "TypeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_3.raw.js"),
            "TypeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_4.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_5.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_6.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_7.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_8.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_9.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_10.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options.raw.js"),
            include_str!("cases/invalid_options_11.raw.js"),
            "TypeError",
        ),
        (
            include_str!("cases/invalid_options_12.raw.js"),
            include_str!("cases/invalid_options_13.raw.js"),
            "TypeError",
        ),
        (
            include_str!("cases/invalid_options_14.raw.js"),
            include_str!("cases/invalid_options_15.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options_16.raw.js"),
            include_str!("cases/invalid_options_17.raw.js"),
            "RangeError",
        ),
        (
            include_str!("cases/invalid_options_16.raw.js"),
            include_str!("cases/invalid_options_18.raw.js"),
            "RangeError",
        ),
    ] {
        check(
            &realm,
            &format!(
                include_str!("cases/invalid_options.js.in"),
                constructor = constructor,
                options = options,
                error = error
            ),
        );
    }
}

/// Reentrant option getters use guest frames with or without optional
/// quotas. Frame exhaustion cannot be caught by guest code.
#[test]
fn nested_option_getters() {
    let script = include_str!("cases/nested_option_getters.js");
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

/// Fractional precision rejects wrapping and nonfinite Numbers before
/// consulting roundingMode, even when smallestUnit would override it.
#[test]
fn original_precision() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/original_precision.js"));
}

/// Recursive formatting of a second receiver cannot redirect the first.
#[test]
fn nested_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, include_str!("cases/nested_receiver.js"));
}
