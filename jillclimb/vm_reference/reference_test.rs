//! Original binding targets across right-hand effects and guest calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Program, Realm, Value, compile,
};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed to compile: {e}"))
}

/// Strict `PutValue` still throws on an unresolvable reference if RHS
/// evaluation creates a global property. Its creation remains observable.
#[test]
fn unresolvable_before_write() {
    let observe = program("missing");
    for source in [
        "'use strict'; missing = (globalThis.missing=4, 2)",
        "'use strict'; ({x: missing = (globalThis.missing=4, 2)}={})",
        "'use strict'; [missing = (globalThis.missing=4, 2)] = []",
        "'use strict'; ({x: missing} = {get x() {globalThis.missing=4; return 2}})",
    ] {
        let assignment = program(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let Err(ExecutionError::Exception(error)) = run(realm.execute(&assignment)) else {
                panic!("expected unresolvable assignment: {source}");
            };
            assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Reference));
            assert_eq!(run(realm.execute(&observe)).unwrap(), Value::Number(4.0));
        }
    }
}

/// Compound and logical writes retain their original base and perform
/// exactly one read. Nested assignments use distinct private register pairs.
#[test]
fn nested_targets() {
    let assignment = program(
        "let a=1, b=2, c=3, r=a+=(b*=c+=4);
         a ||= 0; c &&= (a=2);
         { let b=100; b+=4; }
         a===2 && b===14 && c===2 && r===15",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&assignment)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Global accessors see the global object and exactly one setter
/// argument. The setter's return cannot replace the assignment result.
#[test]
fn global_accessors() {
    let assignment = program(
        "let log=0, result=0;
         Object.defineProperty(globalThis,'item',{
             get(){log=log*10+1; return this===globalThis ? 10 : 0},
             set(x){log=log*10+3; result=this===globalThis ? x : 0; return 99}
         });
         let value=item+=(log=log*10+2, 7);
         let read=item;
         log===1231 && result===17 && value===17 && read===10",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&assignment)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// A throwing setter ends the inner assignment before the outer write.
/// Strict accessors receive this realm's global binding object.
#[test]
fn abrupt_accessor_does_not_commit_outer_write() {
    for directive in ["", "'use strict';"] {
        let source = format!(
            "{directive}
            let saved=3, caught=false;
            Object.defineProperty(globalThis, 'item', {{
                get() {{ return this === globalThis; }},
                set(value) {{ throw this === globalThis && value === 7; }}
            }});
            try {{ saved = (item = 7); }} catch (e) {{ caught = e; }}
            caught && item && saved === 3"
        );
        let test = program(&source);
        drop(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
        }
    }
}
