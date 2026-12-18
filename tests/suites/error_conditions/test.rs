//! Check exception types and observable effects independently of diagnostic text.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{Policy, Realm, Value, compile};
use jillclimb_host::run;
use jillclimb_limited_host::Limited;
use jillclimb_subject::{CompileOptions, Error, Grants, Observed, Subject};

fn check(source: &str) {
    let engine = Subject::new().unwrap();
    let result = engine.run(Grants::default(), |session| {
        session.script(include_str!("assert.js"))?;
        session.script(source)
    });
    assert!(
        matches!(result.result, Ok(Observed::Boolean(true))),
        "{result:?}"
    );
}

/// Invalid trap results must not hide or change protected target state.
#[test]
fn proxy_invariants() {
    check(include_str!("proxy.js"));
}

/// A huge array-like length must not obscure the first invalid trap key.
#[test]
fn invalid_first_key() {
    check(include_str!("cases/invalid_first_key.js"));
}

fn check_limited(source: &str) {
    let policy = Policy::permissive();
    let realm = Realm::new(&Limited, &policy);
    let source = format!("{}\n{source}", include_str!("assert.js"));
    let code = run(compile(
        &Limited,
        &source,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// Overflow unwinds both ordinary and spread calls. Each throw uses a
/// fresh intrinsic `RangeError` even after the global constructor is replaced.
#[test]
fn stack_error_identity() {
    check_limited(include_str!("cases/stack_error_identity.js"));
}

/// Cyclic lookups throw a catchable `RangeError` at the host's call limit.
/// The proxy remains usable after the cycle is removed.
#[test]
fn cyclic_proxy_lookup() {
    check_limited(include_str!("cases/cyclic_proxy_lookup.js"));
}

/// Input and option validation, iterator closure and strict zip exhaustion.
#[test]
fn iterator_helpers() {
    check(include_str!("iterator_helpers.js"));
}

/// A failed step, abrupt loop exit and generator reentry have distinct effects.
#[test]
fn iteration() {
    check(include_str!("iteration.js"));
}

/// The compiler rejects escaped keywords even before dynamic evaluation.
#[test]
fn escaped_keyword() {
    let engine = Subject::new().unwrap();
    let result = engine.compile(
        include_str!("cases/escaped_keyword.raw.js"),
        CompileOptions::default(),
    );
    assert!(matches!(result, Err(Error::Syntax(_))));
}

/// Early errors precede evaluation; runtime errors preserve prior assignments.
#[test]
fn destructuring() {
    check(include_str!("destructuring.js"));
}

/// Invalid arguments, receivers and data must fail at the specified operation.
#[test]
fn builtins() {
    check(include_str!("builtins.js"));
}

/// A sparse unshift moves the last item beyond the array-index range before
/// the length update fails. Some shells traverse every hole, so run locally.
#[test]
fn sparse_unshift() {
    check(include_str!("cases/sparse_unshift.js"));
}
