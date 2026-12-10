//! Guest-visible state and budget invariants at an idle snapshot boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Resource, Value, compile};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Aliased buffers, closures, iterators, `RegExp` and Temporal objects retain
/// their behavior. Continuing from either codec consumes the same resources.
#[test]
fn retained_guest_state() {
    for row in include_str!("states.tsv").lines() {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap();
        let jobs: usize = fields.next().unwrap().parse().unwrap();
        let compile_script = |source| {
            run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap()
        };
        let setup = compile_script(fields.next().unwrap());
        let check = compile_script(fields.next().unwrap());
        assert!(fields.next().is_none());
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let live = Realm::new(&Local, &policy);
                run(live.execute(&setup)).unwrap();
                let mut image = Output::new(encoding);
                let checkpoint = live.snapshot(&mut image).unwrap();
                let resumed = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut image.input(),
                ))
                .unwrap();
                for realm in [&live, &resumed] {
                    for _ in 0..jobs {
                        assert!(run(realm.run_next_job()).unwrap(), "{name}");
                    }
                    assert_eq!(
                        run(realm.execute(&check)).unwrap(),
                        Value::Boolean(true),
                        "{name}"
                    );
                }
                let mut before = Output::new(encoding);
                let mut after = Output::new(encoding);
                let a = live.snapshot(&mut before).unwrap();
                let b = resumed.snapshot(&mut after).unwrap();
                assert!(before.bytes() == after.bytes(), "{name}");
                for &resource in Resource::ALL {
                    assert_eq!(
                        a.budget().used(resource),
                        b.budget().used(resource),
                        "{name} {resource:?}"
                    );
                }
            }
        }
    }
}
