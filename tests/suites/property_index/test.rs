//! Chronological property lookup and regeneration in independent realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Interleaved writes, older keys and symbols break up ordered runs. Reads
/// across those boundaries preserve deletions, inherited keys and aliases.
#[test]
fn interleaved_runs() {
    let policy = Policy::default();
    let source = r#"
        const key = Symbol(), a = [];
        a[key] = -1;
        for (let i = 0; i < 8192; ++i) {
            if (i === 2048) {
                delete a[100];
                a[100] = {value: 9};
                a[Symbol()] = true;
            }
            a.push({value: i});
        }
        delete a[1234];
        delete a[7777];
        a[7777] = a[100];
        for (let i = 0; i < a.length; ++i) {
            if (i === 1234) {
                if (i in a) throw 1;
            } else if (a[i].value !== (i === 100 || i === 7777 ? 9 : i)) throw 2;
        }
        a[key] === -1 && a[100] === a[7777] && a.push === Array.prototype.push
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Permuted indexed writes, ordered reads and validation of the resulting
/// graph fit the default budgets. Both restores retain the same lookup costs.
#[test]
fn permuted_indices() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        r#"
        const a = new Array(8192);
        let i=0;
        while (i<a.length) {
            a[(i*787)%8192] = i;
            i++;
        }
        "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        r#"
        let sum = 0;
        while (i>0) { --i; sum += a[i]; }
        Object.defineProperty(a, "17", {configurable:false});
        a.length=10;
        a[18] = 23;
        sum===8192*8191/2 && a.length===19 && a[18]===23 &&
            a[8191]===undefined && a[17]!==undefined
        "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&setup)).unwrap();
    let inputs = [Encoding::Fixed, Encoding::Varint].map(|encoding| {
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        (output, checkpoint)
    });
    let evaluate = |instance: &Realm<'_, Local>| {
        assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        let mut output = Output::new(Encoding::Varint);
        let state = instance.snapshot(&mut output).unwrap();
        (output, state.budget().used(Resource::Fuel))
    };
    let (expected, fuel) = evaluate(&realm);
    for (bytes, checkpoint) in inputs {
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut bytes.input(),
        ))
        .unwrap();
        let (actual, used) = evaluate(&restored);
        assert_eq!(used, fuel);
        assert_eq!(actual.bytes(), expected.bytes());
    }
}

/// Failed declaration batches leave the previous global property and aliases
/// intact. A committed replacement keeps its position in the key list.
#[test]
fn global_aliases() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    execute(
        r#"
        const target=globalThis, marker=Symbol("first"), conflict=23;
        target.first=1;
        target[marker]=2;
        target.last=3;
    "#,
    )
    .unwrap();
    assert!(matches!(
        execute("function first() {} var staged; var conflict;"),
        Err(ExecutionError::Exception(_))
    ));
    assert_eq!(
        execute("first===1 && target[marker]===2 && !('staged' in target)").unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(
        execute(
            r#"
        function first() { return 4 }
        var staged;
        const order=Object.keys(target);
        target.first()===4 && target[marker]===2 && target.last===3 &&
            order.indexOf("first")<order.indexOf("last") &&
            order.indexOf("last")<order.indexOf("staged")
    "#
        )
        .unwrap(),
        Value::Boolean(true)
    );
}

/// A mapped read observes the current parameter. Deletion, an intervening
/// getter and a later data property cannot revive the detached mapping.
#[test]
fn mapped_receiver() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        r#"
        function f(x) {
            const a=arguments, s=Symbol("0");
            for (let i=1; i<80; i++) a[i]=i;
            a[s]=3;
            const p=new Proxy(a, {get(t, k, r) { return Reflect.get(t, k, r) }});
            x=5;
            const mapped=p[0];
            delete a[0];
            Object.defineProperty(a,"0",{get() {return this[s]},configurable:true});
            const accessor=p[0];
            delete a[0];
            a[0]=7;
            return mapped===5 && accessor===3 && p[0]===7 && x===5;
        }
        f(11)
        "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Large strict declarations and later escaped references resolve to the
/// same global bindings under the default policy.
#[test]
fn supplementary_names() {
    let policy = Policy::default();
    let mut source = String::from("\"use strict\";\n");
    for i in 0..4608 {
        source.push_str("var ");
        source.push(char::from_u32(0x20000 + (i * 787) % 4608).unwrap());
        source.push_str(";\n");
    }
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&program)).unwrap();
    let program = run(compile(
        &Local,
        r#"
        "use strict";
        \u{20000} = 3; \u{211ff} = 5;
        const d = Object.getOwnPropertyDescriptor(globalThis, "\u{20900}");
        d.value === undefined && d.writable && d.enumerable && !d.configurable &&
            globalThis["\u{20000}"]===3 && globalThis["\u{211ff}"]===5
        "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}
