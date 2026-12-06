//! Restore a live iterator backed by an ordinary guest object.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use snapshot_examples::{Encoding, Output};

/// A custom matcher, getter and closure share aliases across restore.
/// The saved iterator retains its modes even after the flags change.
#[test]
fn custom_matcher() {
    let source = String::from(
        r#"
        (function() {
            let calls = 0, reads = 0, index = 0;
            const hit = {
                get 0() {
                    reads++;
                    return calls === 1 ? "first" : "";
                }
            };
            function make(rx, flags) {
                if (rx !== src || flags !== "vg") throw 1;
                return src;
            }
            const src = {
                constructor: { [Symbol.species]: make },
                flags: "vg",
                exec(s) {
                    if (s !== "🐛" || this !== src) throw 2;
                    calls++;
                    return calls > 2 ? null : hit;
                },
                get lastIndex() { return index; },
                set lastIndex(value) { index = value; }
            };
            const it = RegExp.prototype[Symbol.matchAll].call(src, "🐛");
            const alias = it;
            const first = alias.next().value;
            src.flags = "";
            return function() {
                if (alias !== it || first !== hit) throw 3;
                const second = it.next();
                if (!second.done && second.value !== first) throw 4;
                return 1000 * calls + 100 * reads + 10 * index + (second.done ? 1 : 0);
            };
        })()
    "#,
    );
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            let Value::Object(step) = run(original.execute(&program)).unwrap() else {
                panic!()
            };
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();
            let spent = checkpoint.budget().used(Resource::Fuel);
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(spent));
            let denied = run(Realm::restore(
                &Local,
                &limited,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(denied.call(step, Value::Undefined, &[])),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
            let resumed = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            for realm in [&original, &resumed] {
                for expected in [2220.0, 3221.0, 3221.0] {
                    assert_eq!(
                        run(realm.call(step, Value::Undefined, &[])).unwrap(),
                        Value::Number(expected)
                    );
                }
            }
            let mut before = Output::new(encoding);
            let left = original.snapshot(&mut before).unwrap();
            let mut after = Output::new(encoding);
            let right = resumed.snapshot(&mut after).unwrap();
            assert_eq!(before.bytes(), after.bytes());
            for &resource in Resource::ALL {
                assert_eq!(left.budget().used(resource), right.budget().used(resource));
            }
        }
    }
}
