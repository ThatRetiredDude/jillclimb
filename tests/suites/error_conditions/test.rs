//! Check exception types and observable effects independently of diagnostic text.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_subject::{CompileOptions, Error, Grants, Observed, Subject};

fn check(source: &str) {
    let engine = Subject::new().unwrap();
    let result = engine.run(
        Grants {
            eval: true,
            print: false,
        },
        |session| {
            session.script(include_str!("assert.js"))?;
            session.script(source)
        },
    );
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

/// Cyclic lookup must unwind at a host-selected call limit. Neither the
/// default limit nor the error class is part of the ECMAScript contract.
#[test]
fn cyclic_proxy_lookup() {
    let engine = Subject::new().unwrap();
    let result = engine.run(Grants::default(), |session| {
        session.script(include_str!("assert.js"))?;
        let Observed::Object(limit) =
            session.script("class Limit extends Error {} Limit.prototype")?
        else {
            panic!()
        };
        session.limit_calls(32, Some(&limit))?;
        session.script(
            r"
            for (const cycleInHandler of [true, false]) {
                const target = {}, handler = {}, proxy = new Proxy(target, handler);
                const link = cycleInHandler ? handler : target;
                Object.setPrototypeOf(link, proxy);
                throws(Limit, () => proxy.key);
                throws(Limit, () => 'key' in proxy);
                throws(Limit, () => proxy.key = 3);
                Object.setPrototypeOf(link, null);
                proxy.key = 4;
                check(target.key === 4);
            }
            true;
            ",
        )
    });
    assert!(
        matches!(result.result, Ok(Observed::Boolean(true))),
        "{result:?}"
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
