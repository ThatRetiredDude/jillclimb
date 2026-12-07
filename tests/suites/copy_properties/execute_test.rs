//! Object spread and rest observed through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Source getters run once in key order and may trigger nested copies.
/// Later values reflect their effects, while new properties remain absent.
#[test]
fn getter_order_and_fresh_targets() {
    let policy = Policy::default();
    for source in [
        "let trace = 0; const o = { get y(){ trace = trace*10 + 2; return 3 },
               get 0(){ trace = trace*10 + 1; this.extra = 4; return {...{ z: 9 }}.z }};
         const t = {...o}; trace === 12 && t[0] === 9 && t.y === 3 && t.extra === undefined",
        "const parent = {set x(v){throw 11}}; const t = { __proto__: parent, ...{ x: 42 } };
         t.x === 42",
        "const t = {...null, ...undefined, ...'ab', ...{ 1: 9 }}; t[0] === 'a' && t[1] === 9",
        "let s = 0; const o = {get a(){s = 1; throw 7}, get b(){s = 2}};
         try { let t = {...o}; } catch(e){s = s*10 + e}; s === 17",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e:?}")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Computed keys, including symbols, occupy the exclusion window in binding
/// and assignment patterns. No member of that window may leak into the rest.
#[test]
fn excluded_keys() {
    let policy = Policy::default();
    let source = "const sym = Symbol(); const data = {a:2, [sym]:3, x:7};
        const {a, [sym]:b, ...r} = data; let c, t; ({x:c, ...t} = data);
        a === 2 && b === 3 && r.a === undefined && r[sym] === undefined && r.x === 7
            && c === 7 && t.x === undefined && t.a === 2 && t[sym] === 3";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Nested getters need one native continuation and one guest frame each.
/// The same program exceeds the default and fits exactly 1043 frames on a
/// 128 KiB native stack. Guest catch clauses cannot intercept the limit.
#[test]
fn nested_spread_is_bounded() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let n = 520; const o = {get p(){
                if (n) { n = n - 1; return {...o}.p + 1; } return 0
            }}; let x = 0; try {x = ({...o}).p} catch (e) {x = -1} x";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            for limit in [Limit::Unlimited, Limit::Finite(1043)] {
                policy.set(Resource::Frames, limit);
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(520.0));
            }
            policy.set(Resource::Frames, Limit::Finite(1042));
            for strict in [Policy::default(), policy] {
                let realm = Realm::new(&Local, &strict);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
