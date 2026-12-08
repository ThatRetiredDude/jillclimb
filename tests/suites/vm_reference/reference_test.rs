//! Original binding targets across right-hand effects and guest calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Program, Realm, Value, compile,
    export_cache, import_cache,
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

/// A cached program resolves names in the executing realm. Suspension
/// preserves an unresolvable strict base across a later script's effects.
#[test]
fn suspended_reference_is_realm_local() {
    let source = "'use strict';
        function* write() { return missing = yield 1; }
        let iterator = write();
        iterator.next().value";
    let start = program(source);
    let import = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
        &mut export_cache(&start),
    ))
    .unwrap();
    let existing = program("globalThis.missing = 0");
    let resume = program("globalThis.missing = 4; iterator.next(2).value");
    let observe = program("missing");
    for policy in [Policy::default(), Policy::permissive()] {
        for compiled in [&start, &import] {
            let left = Realm::new(&Local, &policy);
            let right = Realm::new(&Local, &policy);
            run(right.execute(&existing)).unwrap();
            for realm in [&left, &right] {
                assert_eq!(run(realm.execute(compiled)).unwrap(), Value::Number(1.0));
            }
            let Err(ExecutionError::Exception(error)) = run(left.execute(&resume)) else {
                panic!("reference was unresolvable at suspension");
            };
            assert_eq!(left.error_kind(error).unwrap(), Some(ErrorKind::Reference));
            assert_eq!(run(left.execute(&observe)).unwrap(), Value::Number(4.0));
            assert_eq!(run(right.execute(&resume)).unwrap(), Value::Number(2.0));
            assert_eq!(run(right.execute(&observe)).unwrap(), Value::Number(2.0));
        }
    }
}

/// Nested name assignments retain the original sum but see a replacement
/// setter after yield. Failed writes and a loop continue run finally once.
#[test]
fn resume_nested_assignments() {
    let start = program(
        "'use strict';
         let trace = '', total = 1, inner = 0;
         Object.defineProperty(globalThis, 'item', {
             configurable: true,
             get() { trace += 'G'; return null; },
             set() { throw 'stale'; }
         });
         function* update() {
             for (let i = 0; i < 3; ++i) {
                 try {
                     if (i === 1) continue;
                     total += (item ??= (inner = yield i));
                 } finally { trace += i; }
             }
             return total;
         }
         const it = update(), paused = it.next();
         !paused.done && paused.value === 0 && trace === 'G' && inner === 0",
    );
    let resume = program(
        "'use strict';
         total = 50;
         Object.defineProperty(globalThis, 'item', {
             get() { trace += 'g'; return inner; },
             set(value) {
                 if (this !== globalThis || value !== 4 || inner !== 4) throw 'order';
                 trace += 'S';
                 if (fail) throw 'stop';
             }
         });
         let result, caught;
         try { result = it.next(4); } catch (error) { caught = error; }
         it.next().done && inner === 4 && (fail
             ? caught === 'stop' && total === 50 && trace === 'GS0'
             : result.done && result.value === 9 && total === 9 && trace === 'GS01g2')",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        for mode in ["const fail = false", "const fail = true"] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute(&program(mode))).unwrap();
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
            assert_eq!(run(realm.execute(&resume)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Immutable writes report a fresh intrinsic `TypeError` without revealing
/// names or values, invoking guest code, or undoing right-hand effects.
#[test]
fn immutable_write_diagnostic() {
    let code = program(
        "const privateName = 'private value';
         const original = TypeError;
         let calls = 0;
         TypeError = () => { ++calls; };
         Object.defineProperty(original.prototype, 'message', {set(x) { ++calls; }});
         let first, second, effects = 0;
         try { privateName = ++effects; } catch (e) { first = e; }
         try { [privateName] = [++effects]; } catch (e) { second = e; }
         const attr = Object.getOwnPropertyDescriptor(first, 'message');
         first instanceof original && second instanceof original && first !== second &&
             calls === 0 && effects === 2 && privateName === 'private value' &&
             attr.value === 'Attempted to assign to readonly property.' &&
             attr.value === second.message && attr.writable && attr.configurable && !attr.enumerable",
    );
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// An uninitialized binding takes precedence. Only strict writes to a
/// function expression's own name reject the assignment.
#[test]
fn immutable_write_precedence() {
    let code = program(
        "let tdz;
         try { notYet = 2; const notYet = 1; } catch (e) { tdz = e; }
         const sloppy = function name() { name = 1; return name; };
         const strict = function name() { 'use strict'; name = 1; };
         let error;
         try { strict(); } catch (e) { error = e; }
         tdz instanceof ReferenceError && sloppy() === sloppy &&
             error instanceof TypeError && error.message === 'Attempted to assign to readonly property.'",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}
