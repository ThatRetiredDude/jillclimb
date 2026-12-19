//! Date semantics exercised through compilation and isolated execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn exercise(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Integer-to-string conversion is intrinsic even when the argument is
/// an object returning a nonzero `BigInt` and the guest poisons the prototype.
#[test]
fn parse_integer() {
    exercise(include_str!("cases/parse_integer.js"));
}

/// Both entry points preserve their coercion hints and parse a real instant
/// without a clock grant. Equal invalid dates must not count as a match.
#[test]
fn short_year_dates() {
    exercise(include_str!("cases/short_year_dates.js"));
}

/// All locale entries precede the first option. Both the first matching
/// locale and a later fallback format the instant captured before mutation.
#[test]
fn captured_date() {
    exercise(include_str!("cases/captured_date.js"));
}

/// A primitive wrapper becomes observable at the first inherited getter.
/// Later callbacks must receive the same object and its changed properties.
#[test]
fn inherited_options() {
    exercise(include_str!("cases/inherited_options.js"));
}

/// Invalid instants access neither argument. A later invalid locale
/// must be checked before options, and thrown guest values retain identity.
#[test]
fn option_failures() {
    exercise(include_str!("cases/option_failures.js"));
}

/// Construction selects a prototype after argument conversion. Generic
/// toJSON then performs its own conversion before resolving the ISO method.
#[test]
fn date_property_order() {
    exercise(include_str!("cases/date_property_order.js"));
}

/// An inherited ISO method receives the original object. A nonfinite
/// primitive skips the lookup even when its proxy would otherwise throw.
#[test]
fn intercepted_iso_method() {
    exercise(include_str!("cases/intercepted_iso_method.js"));
}

/// A constructor revoked by its prototype trap succeeds with an object
/// prototype and throws only if it must resolve a realm default.
#[test]
fn revoked_constructor() {
    exercise(include_str!("cases/revoked_constructor.js"));
}

/// The constructor and parser share year-first forms and decimal precision.
/// A T delimiter still requires padded calendar and clock fields.
#[test]
fn year_first_clock() {
    exercise(include_str!("cases/year_first_clock.js"));
}

/// Invalid dates preserve callback writes for setUTCDate. Full-year setters
/// instead rebuild from the epoch captured before argument conversion.
#[test]
fn date_setters_capture_before_conversion() {
    exercise(include_str!(
        "cases/date_setters_capture_before_conversion.js"
    ));
}

/// A multi-field constructor must finish each conversion before reading
/// the new target's prototype. Neither callback may lose the date or target.
#[test]
fn constructor_fields() {
    exercise(include_str!("cases/constructor_fields.js"));
}
