//! Guest calls and exception handling through the public embedding interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value, compile,
};

const DEPTH: u16 = 4096;
const COUNT: &str = "
    function f(n) {
        if (n === 0) return 0;
        try { return f(n - 1) + 1; }
        catch (e) { return -1; }
    }
    f;
";

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn count(program: &Program<Vec<u8>>, policy: &Policy, n: u16, success: bool) {
    let realm = Realm::new(&Local, policy);
    let Value::Object(target) = run(realm.execute(program)).unwrap() else {
        panic!("expected f")
    };
    let input = Value::Number(f64::from(n));
    let result = run(realm.call(target, Value::Undefined, &[input]));
    if success {
        assert_eq!(result.unwrap(), input);
    } else {
        assert!(matches!(
            result,
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}

/// Frames include the callee of a direct embedding call. Zero disallows
/// even the root script. Fresh realms apply their limits to shared code.
#[test]
fn frame_boundaries() {
    let program = program(COUNT);
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(0));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        for frames in [1u16, 12] {
            policy.set(Resource::Frames, Limit::Finite(usize::from(frames)));
            count(&program, &policy, frames - 1, true);
            count(&program, &policy, frames, false);
        }
    }
}

/// A workload above the untrusted frame limit completes on a bounded
/// native stack. Guest catches cannot intercept the frame quota.
#[test]
fn deep_calls() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let program = program(COUNT);
            count(&program, &Policy::default(), DEPTH, false);
            count(&program, &Policy::permissive(), DEPTH, true);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Deep guest throws run every finally body in stack order and preserve
/// the original thrown object. A guest throw leaves the realm usable.
#[test]
fn deep_unwind() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            let source = "
                let i=0;
                const token={};
                function g(n) {
                    try {
                        if (n===0) throw token;
                        return g(n-1);
                    } finally {
                        if (n!==i) throw 1;
                        i++;
                    }
                }
                g;
            ";
            let Value::Object(target) = run(realm.execute(&program(source))).unwrap() else {
                panic!("expected g")
            };
            let input = Value::Number(f64::from(DEPTH));
            let Err(ExecutionError::Exception(thrown)) =
                run(realm.call(target, Value::Undefined, &[input]))
            else {
                panic!("expected throw")
            };
            assert_eq!(thrown, run(realm.execute(&program("token;"))).unwrap());
            assert_eq!(
                run(realm.execute(&program("i;"))).unwrap(),
                Value::Number(f64::from(DEPTH) + 1.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Async declarations, arrows and methods share a hidden prototype.
/// Async generators also own a fresh instance prototype but cannot construct.
#[test]
fn async_function_objects() {
    let source = "
        async function f(a,b=0){}
        async function* g(){}
        const a=async()=>0, obj={async m(){}, async *s(){}};
        const parent=Object.getPrototypeOf;
        const fp=parent(f), gp=parent(g);
        let thrown=0;
        try { new f() } catch(e) { if(e.name==='TypeError') ++thrown }
        try { new obj.s() } catch(e) { if(e.name==='TypeError') ++thrown }
        thrown===2 && f.length===1 && f.name==='f' && obj.m.name==='m' &&
        fp===parent(a) && fp===parent(obj.m) && parent(fp)===Function.prototype &&
        !('prototype' in f) && !('prototype' in obj.m) && fp!==gp &&
        gp===parent(obj.s) && gp.prototype===parent(g.prototype) &&
        g.prototype!==obj.s.prototype && g.prototype.constructor===gp &&
        fp.constructor.name==='AsyncFunction' &&
        gp.constructor.name==='AsyncGeneratorFunction';
    ";
    let code = program(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}
