//! Buffer aliases and dormant views across host-defined snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Shrunk and detached views retain their aliases across both encodings.
/// A queued closure can regrow the same buffer and observe retained bytes.
#[test]
fn captured_buffer_aliases() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        "var b = new ArrayBuffer(12, {maxByteLength: 16}); \
         var t = new Uint32Array(b); var d = new DataView(b, 4, 4); \
         d.setUint32(0, 0x11223344, true); b.resize(6); \
         var other = new ArrayBuffer(4); var old = new DataView(other); \
         var moved = other.transfer(); \
         Promise.resolve(0).then(function () { b.resize(16); d.setUint16(2, 0xabcd, true); });",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        "t.at(1) === 0xabcd3344 && t.at(3) === 0 && new Uint8Array(moved).at(0) === 0",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let detached = run(compile(
        &Local,
        "old.getUint8(0)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = live.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&live, &restored] {
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
            let Err(ExecutionError::Exception(error)) = run(realm.execute(&detached)) else {
                panic!()
            };
            assert_eq!(
                realm.error_kind(error).unwrap(),
                Some(jillclimb_interpreter::ErrorKind::Type)
            );
        }
        let mut left = Output::new(encoding);
        let mut right = Output::new(encoding);
        let live = live.snapshot(&mut left).unwrap();
        let restored = restored.snapshot(&mut right).unwrap();
        assert_eq!(left.bytes(), right.bytes());
        for resource in [Resource::MemoryBytes, Resource::Fuel, Resource::Jobs] {
            assert_eq!(
                live.budget().used(resource),
                restored.budget().used(resource)
            );
        }
    }
}

/// A queued reaction captures arbitrary-precision values and aliased
/// signed, unsigned and byte views. Restore preserves their shared bytes
/// without granting extra jobs or fuel.
#[test]
fn queued_integer_view_updates() {
    use jillclimb_interpreter::{Fault, Limit, SnapshotError};
    let limits = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &limits)).unwrap();
    let setup = compile_script(
        "
        const buffer = new ArrayBuffer(16);
        const signed = new BigInt64Array(buffer), alias = signed;
        const unsigned = new BigUint64Array(buffer), bytes = new DataView(buffer);
        const wide = 0x1_8000_0000_0000_0001n;
        signed[0] = -1n;
        const before = signed[0];
        Promise.resolve(wide).then(function (x) {
            bytes.setBigUint64(0, x, true);
            alias[1] = before;
        });
    ",
    );
    let check = compile_script(
        "
        alias === signed && signed[0] === -9223372036854775807n &&
        unsigned[0] === 9223372036854775809n && before === -1n &&
        unsigned.at(-1) === 18446744073709551615n &&
        bytes.getBigInt64(8, true) === before &&
        wide === 27670116110564327425n
    ",
    );
    for limits in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &limits);
            run(live.execute(&setup)).unwrap();
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            let restore = |policy: &Policy| {
                run(Realm::restore(
                    &Local,
                    policy,
                    &checkpoint,
                    &mut stream.input(),
                ))
            };
            let mut reduced = Policy::permissive();
            reduced.set(Resource::Jobs, Limit::Finite(0));
            assert!(matches!(
                restore(&reduced),
                Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            let mut reduced = Policy::permissive();
            reduced.set(
                Resource::Fuel,
                Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
            );
            let stopped = restore(&reduced).unwrap();
            assert!(matches!(
                run(stopped.run_next_job()),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
            let restored = restore(&limits).unwrap();
            for realm in [&live, &restored] {
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            }
            let mut a = Output::new(encoding);
            let mut b = Output::new(encoding);
            let original = live.snapshot(&mut a).unwrap();
            let resumed = restored.snapshot(&mut b).unwrap();
            assert_eq!(a.bytes(), b.bytes());
            for &r in Resource::ALL {
                assert_eq!(original.budget().used(r), resumed.budget().used(r));
            }
        }
    }
}

/// After a snapshot, a queued closure and its replacers share the same
/// iterator, byte storage and protected integer formatter.
#[test]
fn captured_replacement_effects() {
    let setup = r#"
        let matches = "012".matchAll(/(?<n>[0-9])/g);
        matches.next();
        let bytes = new ArrayBuffer(16);
        let writer = new DataView(bytes);
        let reader = new BigUint64Array(bytes);
        let text;
        BigInt.prototype.toString = function() { throw 7; };
        Promise.resolve(18446744073709551616n).then(function(base) {
            text = "xx".replaceAll("x", function(part, offset) {
                let digit = matches.next().value.groups.n;
                let value = base + BigInt(digit);
                writer.setBigUint64(8 * offset, value, true);
                return value;
            });
        });
    "#;
    let check = r#"
        text === "1844674407370955161718446744073709551618"
            && matches.next().done
            && reader.at(0) === 1n && reader.at(1) === 2n
    "#;
    let limits = Policy::default();
    let options = CompileOptions::default();
    let setup = run(compile(&Local, setup, options, &limits)).unwrap();
    let check = run(compile(&Local, check, options, &limits)).unwrap();
    for policy in [limits, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            run(live.execute(&setup)).unwrap();
            let mut image = Output::new(encoding);
            let checkpoint = live.snapshot(&mut image).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            for realm in [&live, &restored] {
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let before = live.snapshot(&mut left).unwrap();
            let after = restored.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for &resource in Resource::ALL {
                assert_eq!(
                    before.budget().used(resource),
                    after.budget().used(resource)
                );
            }
        }
    }
}
