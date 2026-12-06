//! Native errors and conversion effects through the embedding interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Calling a native constructor preserves its original prototype and cause
/// after guest code replaces the global constructor.
#[test]
fn captured_constructor() {
    check(
        r#"
        const Original = TypeError;
        const reason = {};
        TypeError = function () { throw 0; };
        const e = new Original(42, { cause: reason });
        Error.isError(e) && !Error.isError(Original.prototype) &&
          e.cause === reason && Object.getPrototypeOf(e) === Original.prototype &&
          String(e) === "TypeError: 42"
    "#,
    );
}

/// The generic formatter reads name, converts it, then reads message.
/// Abrupt completion from the second getter carries its thrown identity.
#[test]
fn getter_order() {
    check(
        r#"
        let log = "";
        const reason = {};
        const obj = {
            get name() {
                log += "n";
                return { toString() { log += "c"; return "kind"; } };
            },
            get message() { log += "m"; throw reason; }
        };
        let caught;
        try { Error.prototype.toString.call(obj); }
        catch (e) { caught = e; }
        log === "ncm" && caught === reason
    "#,
    );
}

/// A cause inherited through a getter runs after message conversion
/// and produces an own property even when it is undefined.
#[test]
fn inherited_cause() {
    check(
        r#"
        let log = "";
        const message = { toString() { log += "a"; return 17; } };
        const options = Object.create({ get cause() { log += "b"; } });
        const e = new RangeError(message, options);
        const c = Object.getOwnPropertyDescriptor(e, "cause");
        log === "ab" && e.message === "17" && Error.isError(e) &&
          Object.getPrototypeOf(e) === RangeError.prototype &&
          c.value === undefined && c.writable && c.configurable && !c.enumerable
    "#,
    );
}

/// Both suppressed values retain aliases and the third argument becomes
/// the optional message regardless of an unrelated fourth argument.
#[test]
fn suppressed_values() {
    check(
        r#"
        const current = {};
        const e = SuppressedError(current, current, true, { cause: null });
        e.error === current && e.suppressed === current &&
          e.toString() === "SuppressedError: true" &&
          Error.isError(e) && !Object.hasOwn(e, "cause")
    "#,
    );
}
