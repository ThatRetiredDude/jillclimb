//! Native errors and conversion effects through the embedding interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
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

/// The provided new target controls the prototype. A cause inherited
/// through a getter remains an own property even when it is undefined.
#[test]
fn custom_new_target() {
    check(
        r#"
        function Target() {}
        let log = "";
        const message = { toString() { log += "a"; return 17; } };
        const options = Object.create({ get cause() { log += "b"; } });
        const e = Reflect.construct(RangeError, [message, options], Target);
        const c = Object.getOwnPropertyDescriptor(e, "cause");
        log === "ab" && e.message === "17" && Error.isError(e) &&
          Object.getPrototypeOf(e) === Target.prototype &&
          c.value === undefined && c.writable && c.configurable && !c.enumerable
    "#,
    );
}

/// Both suppressed values retain aliases. The third argument supplies
/// the message and the fourth is ignored without probing for a cause.
#[test]
fn suppressed_values() {
    check(
        r#"
        const current = {};
        const unused = new Proxy({ cause: null }, {
            has() { throw 1; },
            get() { throw 2; }
        });
        const e = SuppressedError(current, current, true, unused);
        e.error === current && e.suppressed === current &&
          e.toString() === "SuppressedError: true" &&
          Error.isError(e) && !Object.hasOwn(e, "cause")
    "#,
    );
}

/// Converting raw integers uses the intrinsic decimal formatter. The
/// execution never reads the guest-writable prototype method.
#[test]
fn integer_formatting() {
    check(
        r#"
        BigInt.prototype.toString = function () { throw "wrong function"; };
        const value = BigInt("9007199254740993");
        const e = Error(value);
        e.name = value;
        e.message === "9007199254740993" &&
          String(e) === "9007199254740993: 9007199254740993"
    "#,
    );
}

/// Error construction checks presence before reading the cause again. An
/// inherited has trap can install an own property or suppress the read.
#[test]
fn error_cause_traps() {
    check(
        r#"
        let log = "", count = 0;
        const reason = {};
        const options = Object.create(new Proxy({}, {
            has(target, key) {
                if (key !== "cause") throw 1;
                log += "h";
                if (++count === 3) Object.defineProperty(options, key, { value: undefined });
                return count > 1;
            },
            get(target, key, receiver) {
                if (key !== "cause" || receiver !== options) throw 2;
                log += "g";
                return reason;
            }
        }));
        const message = { toString() { log += "m"; return "text"; } };
        const list = { [Symbol.iterator]() { log += "i"; return [reason].values(); } };
        Reflect.has = Reflect.get = function() { throw 3; };
        const a = new RangeError(message, options);
        const b = AggregateError(list, message, options);
        const c = TypeError(undefined, options);
        const desc = Object.getOwnPropertyDescriptor(c, "cause");
        log === "mhmhgih" && !Object.hasOwn(a, "cause") &&
          b.cause === reason && b.errors[0] === reason && b.message === "text" &&
          desc.value === undefined && desc.configurable && desc.writable && !desc.enumerable
    "#,
    );
}

/// A prototype trap can revoke the new target. Only a non-object result
/// needs the constructor realm fallback, which must then throw.
#[test]
fn revoked_new_target() {
    check(
        r#"
        let calls = 0;
        const prototype = {};
        const message = { toString() { ++calls; return "ready"; } };
        function make(proto) {
            const pair = Proxy.revocable(function() {}, {
                get(target, name) {
                    if (name !== "prototype") throw 1;
                    pair.revoke();
                    return proto;
                }
            });
            return Reflect.construct(TypeError, [message], pair.proxy);
        }
        const e = make(prototype);
        let invalid = false;
        try { make(null); } catch (err) { invalid = err instanceof TypeError; }
        invalid && calls === 1 && Object.getPrototypeOf(e) === prototype && e.message === "ready"
    "#,
    );
}

/// A proxy has no Error brand. Generic string conversion keeps the
/// original receiver and preserves exceptions across ordered trap calls.
#[test]
fn error_proxy_receiver() {
    check(
        r#"
        let log = "", caught;
        const reason = {};
        const pair = Proxy.revocable(new Error(), {
            get(target, key, receiver) {
                if (receiver !== pair.proxy) throw 1;
                if (key === "name") {
                    log += "n";
                    return { toString() { log += "t"; return "unchecked"; } };
                }
                if (key === "message") { log += "m"; throw reason; }
                throw 2;
            }
        });
        const brand = Error.isError(pair.proxy);
        try { Error.prototype.toString.call(pair.proxy); } catch (e) { caught = e; }
        pair.revoke();
        !brand && !Error.isError(pair.proxy) && caught === reason && log === "ntm"
    "#,
    );
}

/// Exceptions in either cause phase prevent iterator acquisition.
#[test]
fn cause_failures() {
    check(
        r#"
        let failures = 0;
        const reason = {};
        const list = { get [Symbol.iterator]() { throw "early"; } };
        const fail = () => { throw reason; };
        for (const traps of [{has: fail}, {has: () => true, get: fail}]) {
            try { new AggregateError(list, "message", new Proxy({}, traps)); }
            catch (e) { if (e === reason) ++failures; }
        }
        failures === 2
    "#,
    );
}

/// Nested cause traps run on guest frames. Exhausting a re-enabled
/// frame limit bypasses the guest catch even under the permissive policy.
#[test]
fn nested_cause_traps() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
                let remaining = 48;
                const opts = new Proxy({}, {
                    has() { return true; },
                    get() { return --remaining ? Error("n", opts).cause : "last"; }
                });
                try { Error("n", opts).cause === "last"; } catch (e) { false; }
            "#;
            check(source);
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(32));
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
