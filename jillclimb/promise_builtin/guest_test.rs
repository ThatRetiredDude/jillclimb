//! Promise behavior observed through the public interpreter API.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    run(realm.execute(&program)).unwrap_or_else(|error| panic!("cannot execute {source}: {error}"))
}

/// Try passes arbitrarily many arguments in order, calls synchronously,
/// and preserves the identity of a returned promise of the same constructor.
#[test]
fn try_identity_and_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        r#"
        const deferred = Promise.withResolvers();
        let seen = 0;
        const same = Promise.try((a,b,c,d,e,f) => {
            seen = a*1e5 + b*1e4 + c*1e3 + d*1e2 + e*10 + f;
            return deferred.promise;
        }, 1,2,3,4,5,6);
        same === deferred.promise && seen === 123456;
    "#,
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// The embedder may call a retained resolver after compilation and
/// evaluation. A throwing reaction propagates identity to a later job.
#[test]
fn retained_resolver_and_throwing_reaction() {
    let realm = Realm::new(&Local, &Policy::default());
    let Value::Object(resolve) = eval(
        &realm,
        r#"
        const d = Promise.withResolvers();
        const item = {};
        let ok = false;
        d.promise.then(x => { throw x; }).catch(e => {ok = (e === item);});
        d.resolve;
    "#,
    ) else {
        panic!("missing resolver")
    };
    assert!(!run(realm.run_next_job()).unwrap());
    let item = eval(&realm, "item");
    assert_eq!(
        run(realm.call(resolve, Value::Null, &[item])).unwrap(),
        Value::Undefined
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "ok"), Value::Boolean(false));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(eval(&realm, "ok"), Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Settling two dormant reactions requires two available job slots at
/// once. Guest code cannot catch exhaustion or resume a retired realm.
#[test]
fn settlement_enforces_the_ready_quota() {
    let program = run(compile(
        &Local,
        r#"
        const d=Promise.withResolvers();
        d.promise.then();
        d.promise.then();
        try { d.resolve(9); } catch (e) { throw 1; }
    "#,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for n in [0, 1, 2] {
            policy.set(Resource::Jobs, Limit::Finite(n));
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&program));
            if n < 2 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            } else {
                result.unwrap();
                assert!(run(realm.run_next_job()).unwrap());
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// Repeated adoption makes progress one job at a time with a constant
/// guest-frame quota and a 128 KiB native stack.
#[test]
fn thenable_chain_fits_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::default();
            policy.set(Resource::Frames, Limit::Finite(8));
            policy.set(Resource::Jobs, Limit::Finite(1));
            let realm = Realm::new(&Local, &policy);
            eval(
                &realm,
                r#"
            let left=256;
            let finalValue=0;
            const t={then:function(yes,no){
                left=left-1;
                if (left===0) yes(17);
                else yes(t);
                no(0);
            }};
            Promise.resolve(t).then(n=>{finalValue=n;});
        "#,
            );
            for _ in 0..257 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(eval(&realm, "finalValue"), Value::Number(17.0));
        })
        .unwrap()
        .join()
        .unwrap();
}
