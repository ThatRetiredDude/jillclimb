//! Notifications of aliased shared locations through the public async API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Count conversion may register and notify new waits. An omitted
/// count is unlimited, but an object returning undefined means zero.
#[test]
fn count_and_reentry() {
    for policy in [Policy::default(), Policy::permissive()] {
        let script =
            |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
        let program = script(include_str!("wait_cases/count_and_reentry.js"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            run(realm.execute(&script(include_str!("wait_cases/count_and_reentry_2.js")))).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Infinite waits are dormant until notification. Growth, aliases of
/// different integer widths and restored job queues preserve FIFO order.
#[test]
fn pending_snapshots() {
    let base = Policy::default();
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &base)).unwrap();
    let setup = script(include_str!("wait_cases/pending_snapshots.js"));
    let notify = script(include_str!("wait_cases/pending_snapshots_2.js"));
    let read = script(include_str!("wait_cases/pending_snapshots_3.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            for realm in [&live, &restored] {
                assert_eq!(run(realm.execute(&notify)).unwrap(), Value::Boolean(true));
                for _ in 0..3 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = live.snapshot(&mut left).unwrap();
            let b = restored.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for resource in [Resource::MemoryBytes, Resource::Fuel, Resource::Jobs] {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}
