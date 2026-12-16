//! Guest-visible state and budget invariants at an idle snapshot boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Pristine, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Deleting the global Intl binding preserves locale methods across a snapshot.
#[test]
fn locale_methods_survive_restore() {
    let policy = Policy::default();
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script("typeof Intl === 'object' && delete globalThis.Intl");
    let check = script(
        "const v = { toLocaleString() { return arguments.length; } };\
         typeof Intl === 'undefined' &&\
         [v].toLocaleString('en', {}) === '2' &&\
         (2000n).toLocaleString('en') === '2,000' &&\
         (2000).toLocaleString('en') === '2,000'",
    );
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    let live = Realm::from_template(&Local, &policy, &template);
    assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
    let mut image = Output::new(Encoding::Varint);
    let saved = live.snapshot(&mut image).unwrap();
    let restored = run(Realm::restore(&Local, &policy, &saved, &mut image.input())).unwrap();
    for realm in [&live, &restored] {
        assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
    }
}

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
