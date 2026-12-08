//! Error stack access and writes through the public execution interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn check(source: &str) {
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

/// The inherited accessors retain their specified metadata. The getter
/// exposes no frames and never reads public error properties.
#[test]
fn getter_and_metadata() {
    check(
        r#"
        const d = Object.getOwnPropertyDescriptor(Error.prototype, 'stack');
        const error = TypeError('hidden');
        Object.defineProperty(error, 'message', { get() { throw 1; } });
        Object.defineProperty(error, 'name', { get() { throw 2; } });
        !d.enumerable && d.configurable && d.get.length === 0 && d.set.length === 1 &&
          d.get.name === 'get stack' && d.set.name === 'set stack' &&
          !Object.hasOwn(error, 'stack') && error.stack === '' &&
          SuppressedError(1, 2).stack === '' && AggregateError([]).stack === '' &&
          Error.prototype.stack === undefined && Object.create(error).stack === undefined;
    "#,
    );
}

/// The getter checks the receiver's own brand without following a proxy.
/// Neither accessor accepts primitives and the setter never coerces values.
#[test]
fn receiver_and_argument_checks() {
    check(
        r#"
        const d = Object.getOwnPropertyDescriptor(Error.prototype, 'stack');
        const revoked = Proxy.revocable(Error(), {});
        revoked.revoke();
        let count = 0;
        try { d.get.call(0); } catch(e) { if(e instanceof TypeError) count++; }
        try { d.set.call(null, 'x'); } catch(e) { if(e instanceof TypeError) count++; }
        try { d.set.call(Error.prototype, 'x'); } catch(e) { if(e instanceof TypeError) count++; }
        const p = new Proxy({}, {getOwnPropertyDescriptor() {throw 1;}});
        try { d.set.call(p, {toString() {throw 2;}}); } catch(e) { if(e instanceof TypeError) count++; }
        count === 4 && d.get.call(revoked.proxy) === undefined;
    "#,
    );
}

/// Assignment creates an ordinary own data property. Deleting it
/// restores access to the redacted trace even after public rebinding.
#[test]
fn shadowing() {
    check(
        r#"
        const e = new RangeError();
        const d = Object.getOwnPropertyDescriptor(Error.prototype, 'stack');
        Error = 0;
        e.stack = 'guest';
        const own = Object.getOwnPropertyDescriptor(e, 'stack');
        d.set.call(e, 'changed');
        const changed = e.stack;
        delete e.stack;
        own.writable && own.configurable && own.enumerable &&
          own.value === 'guest' && changed === 'changed' && e.stack === '';
    "#,
    );
}

/// The setter ignores inherited blockers, invokes own setters and
/// propagates each abrupt completion independently of the caller's mode.
#[test]
fn own_setters_and_rejections() {
    check(
        r#"
        const set = Object.getOwnPropertyDescriptor(Error.prototype, 'stack').set;
        const obj = {set stack(v) { if (this === obj && v === 'mine') throw obj; }};
        const child = Object.create(obj);
        let count = 0;
        try { set.call(obj, 'mine'); } catch(e) { if (e === obj) count++; }
        try { set.call(Object.freeze({}), 'x'); } catch(e) { if(e instanceof TypeError) count++; }
        try { set.call(Object.freeze({stack: ''}), 'x'); } catch(e) { if(e instanceof TypeError) count++; }
        const p = new Proxy({}, {defineProperty() { return false; }});
        try { set.call(p, 'x'); } catch(e) { if(e instanceof TypeError) count++; }
        count === 4 && set.call(child, 'own') === undefined && child.stack === 'own';
    "#,
    );
}

/// Copying the setter to its receiver can repeatedly invoke the same
/// setter. Only metered frames grow and exhaustion bypasses guest catch.
#[test]
fn recursive_assignment() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
                const obj = {};
                const setter = Object.getOwnPropertyDescriptor(Error.prototype, "stack").set;
                Object.defineProperty(obj, "stack", { set: setter });
                try { obj.stack = "x"; } catch(e) { 1; }
            "#;
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(512));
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

/// Both encodings retain detached accessor identities, the redacted brand,
/// and an own override shared by aliases of the original error.
#[test]
fn snapshot_round_trip() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let setup = r#"
        const err = new Error(), alias = err;
        const pair = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
        err.stack = "before";
        delete Error.prototype.stack;
    "#;
    let verify = r#"
        const before = alias.stack;
        pair.set.call(err, "after");
        before === "before" && alias.stack === "after" &&
          pair.get.call(alias) === "" && pair.get.call({}) === undefined;
    "#;
    let first = run(compile(&Local, setup, options, &policy)).unwrap();
    let next = run(compile(&Local, verify, options, &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(realm.execute(&next)).unwrap(), Value::Boolean(true));
        assert_eq!(run(restored.execute(&next)).unwrap(), Value::Boolean(true));
    }
}
