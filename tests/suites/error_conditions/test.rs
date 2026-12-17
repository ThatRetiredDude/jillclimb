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
    check(
        r"
        let seen = 0;
        const keys = { length: Infinity, get 0() { ++seen; return 7; }, get 1() { throw 1; } };
        throws(TypeError, () => Reflect.ownKeys(new Proxy({}, { ownKeys: () => keys })));
        seen === 1;
        ",
    );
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
    check_limited(
        r"
        const Original = RangeError;
        RangeError = TypeError;
        function recurse() { return 1 + recurse(); }
        function spread() { return 1 + spread(...[]); }
        function take(f) { try { f(); } catch (error) { return error; } }
        const a = take(recurse), b = take(spread);
        a !== b && a instanceof Original && b instanceof Original
        ",
    );
}

/// Cyclic lookups throw a catchable `RangeError` at the host's call limit.
/// The proxy remains usable after the cycle is removed.
#[test]
fn cyclic_proxy_lookup() {
    check_limited(
        r"
        for (const cycle of ['handler', 'target', 'indirect']) {
            const target = {}, handler = {}, proxy = new Proxy(target, handler);
            const link = cycle === 'handler' ? handler : target;
            Object.setPrototypeOf(link, cycle === 'indirect' ? Object.create(proxy) : proxy);
            throws(RangeError, () => proxy.key);
            throws(RangeError, () => 'key' in proxy);
            throws(RangeError, () => proxy.key = 3);
            Object.setPrototypeOf(link, null);
            proxy.key = 4;
            check(target.key === 4);
        }
        true;
        ",
    );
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
    let result = engine.compile(r"[tr\u0075e] = [0]", CompileOptions::default());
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
    check(
        r"
        const last = 2 ** 32 - 2;
        const items = [];
        items[last] = 3;
        throws(RangeError, () => items.unshift(8));
        items[0] === 8 && !(last in items) && items[last + 1] === 3 && items.length === last + 1;
        ",
    );
}
