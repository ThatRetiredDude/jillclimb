//! Buffer aliases and dormant views across host-defined snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, ExecutionError, Policy, Realm, Resource, Value, compile};
use snapshot_examples::{Encoding, Output};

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
                Some(jillclimb::ErrorKind::Type)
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
