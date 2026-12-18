//! Independent evaluations of one module whose jobs share a realm's FIFO.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;

use jillclimb::{
    CompileOptions, ExecutionError, Goal, Limit, Policy, Program, Realm, Resource, Value, compile,
    export_cache, import_cache,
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
            let start = |realm: &Realm<'_, Local>, body: &Program<Vec<u8>>| {
                run(pin!(realm.execute(&setup))).unwrap();
                let roots = [0, 1, 2].map(|i| {
                    let Value::Object(id) = run(pin!(realm.execute(body))).unwrap() else {
                        panic!("missing evaluation promise");
                    };
                    assert_eq!(realm.promise_result(id).unwrap(), None);
                    let promise = realm.retain(Value::Object(id)).unwrap().persist().unwrap();
                    let token = run(pin!(realm.execute(&script(&format!(
                        include_str!("cases/repeated_roots.js.in"),
                        i = i
                    )))))
                    .unwrap();
                    assert!(matches!(token, Value::Object(_)));
                    (promise, realm.retain(token).unwrap().persist().unwrap())
                });
                assert!(!run(pin!(realm.run_next_job())).unwrap());
                roots
            };
            let roots = start(&live, &fresh);
            let cached_roots = start(&replay, &cached);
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
                replay = run(pin!(Realm::restore(
                    &Local,
                    &policy,
                    &mark,
                    &mut saved.input()
                )))
                .unwrap();
                for realm in [&live, &replay] {
                    if cut == 0 {
                        run(pin!(realm.execute(&release))).unwrap();
                    } else {
                        assert_eq!(run(pin!(realm.run_next_job())).unwrap(), cut < 10);
                    }
                }
            }
            for (realm, roots) in [(&live, roots), (&replay, cached_roots)] {
                assert_eq!(
                    run(pin!(realm.execute(&check))).unwrap(),
                    Value::Boolean(true)
                );
                let roots = roots.map(|(id, token)| {
                    let Value::Object(id) = realm.claim(id).unwrap().get().unwrap() else {
                        panic!("expected promise")
                    };
                    (id, realm.claim(token).unwrap().get().unwrap())
                });
                assert_eq!(
                    realm.promise_result(roots[1].0).unwrap(),
                    Some(Value::Undefined)
                );
                for (id, token) in [roots[0], roots[2]] {
                    assert!(
                        matches!(realm.promise_result(id), Err(ExecutionError::Exception(value)) if value == token)
                    );
                }
            }
        }
    }
}
