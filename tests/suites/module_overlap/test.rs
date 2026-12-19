//! Independent evaluations of one module whose jobs share a realm's FIFO.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;

use jillclimb::{
    CompileOptions, ExecutionError, Goal, Limit, OwnedObject, Policy, Program, Realm, Resource,
    Value, ValueHandle, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const BODY: &str = include_str!("cases/body.js");

fn script(source: &str) -> Program<Vec<u8>> {
    run(pin!(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default()
    )))
    .unwrap()
}

/// Reversed releases, including two distinct rejections, must retain their
/// original identities and job order across a restore between every pair of jobs.
#[test]
fn repeated_roots() {
    let setup = script(include_str!("cases/repeated_roots.js"));
    let release = script(include_str!("cases/repeated_roots_2.js"));
    let check = script(include_str!("cases/repeated_roots_3.js"));
    let options = CompileOptions {
        goal: Goal::Module,
        ..CompileOptions::default()
    };
    let fresh = run(pin!(compile(&Local, BODY, options, &Policy::default()))).unwrap();
    let cached = run(pin!(import_cache(
        &Local,
        BODY,
        options,
        &Policy::default(),
        &mut export_cache(&fresh)
    )))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(3));
        policy.set(Resource::Jobs, Limit::Finite(3));
        for codec in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            let mut replay = Realm::new(&Local, &policy);
            let roots = start(&live, &setup, &fresh);
            let mut replay_roots = start(&replay, &setup, &cached);
            // Three await resumptions, three finally resumptions and three
            // module completion reactions follow the release.
            for cut in 0..=10 {
                let mut before = Output::new(codec);
                let direct = live.snapshot(&mut before).unwrap();
                let mut saved = Output::new(codec);
                let mark = replay.snapshot(&mut saved).unwrap();
                assert!(before.bytes() == saved.bytes(), "idle cut {cut}");
                for &resource in Resource::ALL {
                    assert_eq!(direct.budget().used(resource), mark.budget().used(resource));
                }
                let selected = replay_roots.map(|(promise, token)| {
                    (
                        mark.object(promise.key()).unwrap(),
                        mark.object(token.key()).unwrap(),
                    )
                });
                replay = run(pin!(Realm::restore(
                    &Local,
                    &policy,
                    &mark,
                    &mut saved.input()
                )))
                .unwrap();
                replay_roots = selected.map(|(id, token)| {
                    (
                        replay.restored_object(id).unwrap(),
                        replay.restored_object(token).unwrap(),
                    )
                });
                for realm in [&live, &replay] {
                    if cut == 0 {
                        run(pin!(realm.execute(&release))).unwrap();
                    } else {
                        assert_eq!(run(pin!(realm.run_next_job())).unwrap(), cut < 10);
                    }
                }
            }
            for (realm, roots) in [(&live, roots), (&replay, replay_roots)] {
                assert_eq!(
                    run(pin!(realm.execute(&check))).unwrap(),
                    Value::Boolean(true)
                );
                assert_eq!(
                    realm
                        .promise_result(realm.object_handle(&roots[1].0).unwrap())
                        .unwrap(),
                    Some(ValueHandle::Undefined)
                );
                for (promise, reason) in [&roots[0], &roots[2]] {
                    let id = realm.object_handle(promise).unwrap();
                    let token = realm.value_handle(reason.as_value()).unwrap();
                    assert!(
                        matches!(realm.promise_result(id), Err(ExecutionError::Exception(value)) if value == token)
                    );
                }
            }
        }
    }
}

fn start<'r>(
    realm: &'r Realm<'_, Local>,
    setup: &Program<Vec<u8>>,
    body: &Program<Vec<u8>>,
) -> [(OwnedObject<'r>, OwnedObject<'r>); 3] {
    run(pin!(realm.execute(setup))).unwrap();
    let roots = [0, 1, 2].map(|i| {
        let promise = run(pin!(realm.execute_owned_object(body)))
            .unwrap()
            .unwrap();
        assert_eq!(
            realm
                .promise_result(realm.object_handle(&promise).unwrap())
                .unwrap(),
            None
        );
        let token = run(pin!(realm.execute_owned_object(&script(&format!(
            include_str!("cases/repeated_roots.js.in"),
            i = i
        )))))
        .unwrap()
        .unwrap();
        (promise, token)
    });
    assert!(!run(pin!(realm.run_next_job())).unwrap());
    roots
}
