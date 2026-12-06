//! Exercise keyed collections through compilation and public realm execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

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

/// One program works across independent realms. Cursors see deleted
/// and reinserted keys in their new position, even in a later evaluation.
#[test]
fn isolated_cursors() {
    let policy = Policy::default();
    let init =
        String::from("let m=new Map(); m.set(-0,3); m.set(1,4); let it=m.keys(); it.next().value");
    let code = run(compile(&Local, &init, CompileOptions::default(), &policy)).unwrap();
    drop(init);
    let first = Realm::new(&Local, &policy);
    let second = Realm::new(&Local, &policy);
    for realm in [&first, &second] {
        assert!(
            run(realm.execute(&code))
                .unwrap()
                .same_value(Value::Number(0.0))
        );
    }
    assert_eq!(
        eval(
            &first,
            "m.delete(1); m.set(2,5); m.set(1,6); it.next().value"
        ),
        Value::Number(2.0)
    );
    assert_eq!(eval(&first, "it.next().value"), Value::Number(1.0));
    assert_eq!(eval(&second, "it.next().value"), Value::Number(1.0));
    assert_eq!(eval(&second, "m.get(1)"), Value::Number(4.0));
    assert_eq!(eval(&first, "it.next().done"), Value::Boolean(true));
}

/// Iterators, intrinsic array constructors, map grouping and callback
/// mutation all use the same public execution loop.
#[test]
fn iterable_callbacks() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let set=new Set([1,2,2,3]);
        let m=new Map([[1,4]]);
        let groups=Map.groupBy(set, (v,i)=>i%2);
        set.forEach(x=>{ if(x===1)set.add(4); m.set(x,x*2) });
        m.get(4)+groups.get(0)[1]
    ";
    assert_eq!(eval(&realm, source), Value::Number(11.0));
}

/// Copying Set data occurs before opening keys for difference and after
/// that observable call for union and symmetric difference.
#[test]
fn set_copy_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        function exercise(method) {
            let a=new Set(); a.add(1);
            let b={size:0,has(){},keys(){a.add(2);return {next(){return {done:true}}}}};
            return a[method](b).has(2);
        }
        exercise('union') && exercise('symmetricDifference') && !exercise('difference')
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Weak collections accept ordinary objects and local symbols, and
/// throw for registered symbols when inserting.
#[test]
fn weak_keys() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let m=new WeakMap(); let s=new WeakSet();
        let k=Symbol('a'); let o={}; let threw=false;
        m.set(k,o); s.add(o);
        try { s.add(Symbol.for('b')) } catch (e) {threw=true}
        threw && s.has(m.get(k))
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Guest callbacks recurse on metered guest frames. Enabling only the
/// frame quota makes exhaustion uncatchable even inside a callback.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "
            let m=new Map();
            function insert(k){
                try {return k===0 ? 0 : 1+m.getOrInsertComputed(k-1,insert)}
                catch(e) {return 999}
            }
            m.getOrInsertComputed(128,insert)
        ";
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let trusted = Realm::new(&Local, &policy);
            assert_eq!(
                run(trusted.execute(&program)).unwrap(),
                Value::Number(128.0)
            );
            policy.set(Resource::Frames, Limit::Finite(4));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The constructor captures the adder before opening the iterator, reads
/// each pair in order and preserves an adder throw over a close throw.
#[test]
fn constructor_effects() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let trace=0, marker={}, original=Map.prototype.set, caught=false;
        Map.prototype.set=function(k,v) {
            if(k!==marker || v!==2)throw null;
            trace=trace*10+5; throw marker;
        };
        let pair={
            get 0(){trace=trace*10+3;return marker},
            get 1(){trace=trace*10+4;return 2}
        };
        let seq={
            next(){trace=trace*10+2;return {value:pair}},
            return(){trace=trace*10+6;throw null}
        };
        seq[Symbol.iterator]=()=>{trace=1;Map.prototype.set=original;return seq};
        try{new Map(seq)}catch(e){caught=e===marker}
        caught && trace===123456
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Set predicates acquire and coerce all required methods in order. On a
/// short circuit, a primitive close result replaces the normal false.
#[test]
fn set_predicate_effects() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let trace=0, rejected=false, a=new Set([1]);
        let b={
            get size(){trace=1;return {valueOf(){trace=trace*10+2;return 0}}},
            get has(){trace=trace*10+3;return ()=>true},
            get keys(){trace=trace*10+4;return ()=>({
                next(){trace=trace*10+5;return {value:1}},
                return(){trace=trace*10+6;return 0}
            })}
        };
        try{a.isDisjointFrom(b)}catch(e){rejected=e instanceof TypeError}
        trace===123456 && rejected
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}
