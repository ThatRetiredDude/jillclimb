//! Native work registers and guest callbacks through the public interpreter.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Sorting a copy and sorting in place preserve their separate identities.
/// The same verified code runs in fresh realms under both presets.
#[test]
fn isolated_sorts() {
    let source = String::from(
        r#"
        const src = [10, 2, 1];
        const copy = src.toSorted();
        const same = src.sort((a, b) => a - b);
        copy !== src && same === src && copy[1] === 10 && src[1] === 2;
    "#,
    );
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Guest comparators can invoke nested sorts without using native
/// recursion or losing the suspended outer register window.
#[test]
fn nested_comparators() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = r#"
            function f(n) {
                const a = [2, 1];
                a.sort((x,y) => n > 0 ? (x-y)*f(n-1) : x-y);
                return a[0];
            }
            f(120);
        "#;
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Abrupt comparator completion leaves the original order intact,
/// propagates into guest catches and allows another sort.
#[test]
fn throw_and_retry() {
    let policy = Policy::default();
    let source = r#"
        const a = [2, 1];
        let result = 0;
        try { a.sort(() => { throw 7; }); }
        catch (e) { result = e + a[0]; }
        result + a.sort()[0];
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(10.0));
}

/// Storage and guest-frame quotas terminate outside exception handling.
#[test]
fn work_limits() {
    for (resource, limit, source) in [
        (
            Resource::Frames,
            2,
            "try { [2,1].sort((a,b)=>a-b) } catch(e) { 1; }",
        ),
        (
            Resource::MemoryBytes,
            8 * 1024 * 1024,
            "const a=[]; a[1000000]=1; try { a.sort() } catch(e) { 1; }",
        ),
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&program));
        assert!(
            matches!(result,Err(ExecutionError::Fault(Fault::Exhausted(r))) if r==resource),
            "{result:?}"
        );
    }
}

/// A primitive `BigInt` has its exact decimal spelling for default
/// sorting and raises `TypeError` when returned by a numeric comparator.
#[test]
fn bigint_sorting() {
    let source = r#"
        BigInt.prototype.toString = function() {throw 1;};
        const big = 10000000000000000000002n;
        const ary = [3n, big, -7n, 0n, 22];
        const copy = ary.toSorted();
        let threw = false;
        try { ary.sort(() => 3n); }
        catch(e) { threw = e instanceof TypeError; }
        threw && ary[0] === 3n && copy[0] === -7n && copy[1] === 0n
            && copy[2] === big && copy[3] === 22 && copy[4] === 3n;
    "#;
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}
