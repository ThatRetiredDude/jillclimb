#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} {e:?}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Borrowed static methods still create the intrinsic view. A subarray
/// setter leaves adjacent bytes intact and reports consumed whitespace.
#[test]
fn codec_aliases() {
    check(include_str!("script_cases/codec_aliases.js"));
}

/// A malformed suffix produces a catchable `SyntaxError` after the
/// successful prefix has been published through every shared view.
#[test]
fn malformed_suffix() {
    check(include_str!("script_cases/malformed_suffix.js"));
}

/// Hex parity counts UTF-16 code units, including an unexamined suffix.
/// An odd input rejects before any mutation. An invalid pair preserves
/// earlier bytes when decoding reaches it.
#[test]
fn hex_code_unit_length() {
    check(include_str!("script_cases/hex_code_unit_length.js"));
}

/// A full chunk ends consumption immediately. A valid digit that
/// makes the next chunk too large also shields the rest of the input.
#[test]
fn base64_capacity() {
    check(include_str!("script_cases/base64_capacity.js"));
}

/// Both option getters run before bounds checking. They can grow a
/// length-tracking destination or detach the source before encoding.
#[test]
fn option_effects() {
    check(include_str!("script_cases/option_effects.js"));
}

/// Nested option getters consume guest frames without native recursion.
#[test]
fn nested_options() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| check(include_str!("script_cases/nested_options.js")))
        .unwrap()
        .join()
        .unwrap();
}

/// Proxy-backed options use the original receiver and read each property
/// once. Inherited traps can resize the destination before decoding.
#[test]
fn intercepted_options() {
    check(include_str!("script_cases/intercepted_options.js"));
    check(include_str!("script_cases/intercepted_options_2.js"));
}

/// A bad alphabet suppresses the second read. A revoked proxy and a
/// getter that lies about a frozen property both throw before any write.
#[test]
fn rejected_traps() {
    check(include_str!("script_cases/rejected_traps.js"));
}

/// Re-entering both codecs with equal-length input must not substitute
/// the nested spelling for the outer prefix, even after the view grows.
#[test]
fn nested_source() {
    check(include_str!("script_cases/nested_source.js"));
}
