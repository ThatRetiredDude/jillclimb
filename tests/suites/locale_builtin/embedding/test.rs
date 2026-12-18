//! Locale methods through compiled scripts and independent realms.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn isolated(source: &str) {
    let input = source.to_owned();
    let program = run(compile(
        &Local,
        &input,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(input);
    for policy in [Policy::default(), Policy::permissive()] {
        let result = run(Realm::new(&Local, &policy).execute(&program)).unwrap();
        assert_eq!(result, Value::Boolean(true));
    }
}

/// All seven methods read the Locale's slots. Returned lists and records
/// are fresh, writable and independent of overrides on the guest object.
#[test]
fn explicit_preferences() {
    isolated(include_str!("cases/explicit_preferences.js"));
}

/// Regional overrides can change hours and week data. Time zones use
/// only an explicit region and text direction uses the writing system.
#[test]
fn regional_preferences() {
    isolated(include_str!("cases/regional_preferences.js"));
}

/// An explicit numbering system wins. Otherwise distinct CLDR preferences
/// start with the `NumberFormat` default and never consult guest properties.
#[test]
fn numbering_system_preference() {
    isolated(include_str!("cases/numbering_system_preference.js"));
}

/// Integer conversion cannot consult the mutable prototype. Language
/// aliases are applied before overrides and conversion follows getter order.
#[test]
fn nested_options() {
    isolated(include_str!("cases/nested_options.js"));
}

/// A throw from a getter propagates unchanged and prevents later getters.
#[test]
fn failed_options() {
    isolated(include_str!("cases/failed_options.js"));
}

/// A keyword with no type is present, including when "true" was
/// omitted by canonicalization. Do not substitute regional defaults.
#[test]
fn explicit_empty_keyword() {
    isolated(include_str!("cases/explicit_empty_keyword.js"));
}

/// Ordinary inherited accessors see the original branded receiver.
/// A child of that object has no Locale slots of its own.
#[test]
fn ordinary_accessors() {
    isolated(include_str!("cases/ordinary_accessors.js"));
}

/// Coercing primitive options exposes one shared wrapper to all getters.
/// Omitting options avoids every inherited option on Object.prototype.
#[test]
fn options_receiver() {
    isolated(include_str!("cases/options_receiver.js"));
}

/// The English sort orders are selectable and returned in fresh arrays.
/// Unmatched locales use the specified fallback unless a keyword is present.
#[test]
fn collation_orders() {
    isolated(include_str!("cases/collation_orders.js"));
}

/// The language accessor returns the literal undetermined subtag.
/// Keyword slots use canonical spelling even for converted option values.
#[test]
fn canonical_keyword_slots() {
    isolated(include_str!("cases/canonical_keyword_slots.js"));
}
