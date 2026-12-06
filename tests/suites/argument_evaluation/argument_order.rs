//! Observable effects when collecting arguments for a function call.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Spreading arguments obtains the iterator method exactly once.
#[test]
fn spread_reads_method_once() {
    check(
        "
        let reads = 0;
        const sequence = {
            get [Symbol.iterator]() {
                ++reads;
                return function* () { yield 7 }
            }
        };
        function first(x) { return x }
        first(...sequence) === 7 && reads === 1
    ",
    );
}

/// Both forms of apply reject a non-callable before observing the argument
/// list. With a callable target the length getter's exception must propagate.
#[test]
fn apply_checks_target_before_length() {
    check(
        "
        let reads = 0;
        const list = { get length() { ++reads; throw new URIError() } };
        function rejected(call, target, kind, expected) {
            const before = reads;
            try { call(target) }
            catch (e) { return e instanceof kind && reads - before === expected }
            return false
        }
        const direct = f => Function.prototype.apply.call(f, null, list);
        const reflect = f => Reflect.apply(f, null, list);
        function callable() { throw new Error() }
        rejected(direct, 0, TypeError, 0) &&
        rejected(reflect, 0, TypeError, 0) &&
        rejected(direct, callable, URIError, 1) &&
        rejected(reflect, callable, URIError, 1)
    ",
    );
}
