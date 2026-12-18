//! Buffer aliases and dormant views across host-defined snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, ExecutionError, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Shrunk and detached views retain their aliases across both encodings.
/// A queued closure can regrow the same buffer and observe retained bytes.
#[test]
fn captured_buffer_aliases() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        include_str!("buffer_snapshot_cases/captured_buffer_aliases.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        include_str!("buffer_snapshot_cases/captured_buffer_aliases_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let detached = run(compile(
        &Local,
        include_str!("buffer_snapshot_cases/captured_buffer_aliases_3.js"),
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

/// A queued reaction captures arbitrary-precision values and aliased
/// signed, unsigned and byte views. Restore preserves their shared bytes
/// without granting extra jobs or fuel.
#[test]
fn queued_integer_view_updates() {
    use jillclimb::{Fault, Limit, SnapshotError};
    let limits = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &limits)).unwrap();
    let setup = compile_script(include_str!(
        "buffer_snapshot_cases/queued_integer_view_updates.js"
    ));
    let check = compile_script(include_str!(
        "buffer_snapshot_cases/queued_integer_view_updates_2.js"
    ));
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
            assert!(jillclimb_host::poll(stopped.run_next_job()).is_pending());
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
    let setup = include_str!("buffer_snapshot_cases/captured_replacement_effects_setup.js");
    let check = include_str!("buffer_snapshot_cases/captured_replacement_effects_check.js");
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
