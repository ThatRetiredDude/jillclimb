//! Generator lifetime and guest resumptions through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap_or_else(|err| panic!("{source} {err:?}"))
}

fn check(source: &str) {
    assert_eq!(
        execute(&Realm::new(&Local, &Policy::default()), source),
        Value::Boolean(true),
        "{source}"
    );
}

/// Starting a generator runs its parameter initializers right away.
/// Each yield preserves the expression around the sent value.
#[test]
fn expression() {
    let source = "var x=0; function* f(a=x+=1){ return a+(yield 7); }
        var g=f(), y=x;
        var first=g.next(999), second=g.next(41), last=g.next(4);
        y===1 && !first.done && first.value===7 &&
        second.done && second.value===42 && last.done && last.value===undefined";
    check(source);
}
/// Function calls, separate scripts and aliases rebind the destination
/// register while retaining the original code and captured environment.
#[test]
fn resume_across_programs() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(
        execute(
            &realm,
            "function* f(a){ yield () => a; a += yield 3; return a; }
        var g=f(10), h=g, read=g.next().value; read()"
        ),
        Value::Number(10.0)
    );
    assert_eq!(execute(&realm, "7 + h.next().value"), Value::Number(10.0));
    assert_eq!(
        execute(
            &realm,
            "function call(){ return 3 * g.next(4).value; } call()"
        ),
        Value::Number(42.0)
    );
    assert_eq!(execute(&realm, "read()"), Value::Number(14.0));
}

/// Neither return nor throw into a fresh generator executes its body.
/// Subsequent calls follow the completed-state rules.
#[test]
fn abrupt_start() {
    check(
        "var calls=0; function* f(){ ++calls; yield; }
        var g=f(), a=g.return(3), b=g.return(4), h=f(), reason={}, caught=0;
        try{h.throw(reason)}catch(e){if(e===reason) ++caught}
        try{h.throw(reason)}catch(e){if(e===reason) ++caught}
        caught===2 && calls===0 && a.done && b.done && a.value===3 && b.value===4
            && g.next().done && h.next().done",
    );
}

/// An injected throw uses the handler at the yield. A subsequent return
/// preserves its value while a finally block itself suspends.
#[test]
fn catch_and_finally() {
    check(
        "function* f(){
            try{ yield 1 }catch(e){ yield e }finally{ yield 3 }
            return -1
        }
        var g=f(); g.next();
        var a=g.throw(2), b=g.return(4), c=g.next(5);
        a.value===2 && !a.done && b.value===3 && !b.done && c.value===4 && c.done",
    );
}

/// A guest cannot resume its executing generator or borrow the intrinsic
/// method for a different receiver. Uncaught errors complete the generator.
#[test]
fn invalid_resumptions() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    execute(&realm, "function* f(){ g.next(); yield 0 } var g=f();");
    for source in ["g.next()", "g.next.call({})", "new g.next()", "new f()"] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let err = run(realm.execute(&code)).unwrap_err();
        let ExecutionError::Exception(reason) = err else {
            panic!("{source} {err:?}");
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
    }
    assert_eq!(execute(&realm, "g.next().done"), Value::Boolean(true));
}

/// A generator method preserves its receiver. Custom object prototypes
/// are honored, and primitive prototypes fall back to the intrinsic.
#[test]
fn generator_prototype() {
    check(
        "var obj = { *f(){ yield this } }, f=obj.f;
        var g=obj.f(), before=f.prototype;
        f.prototype={custom:123}; var h=obj.f();
        f.prototype=null; var k=obj.f();
        g.next().value===obj && h.custom===123 && h.next===undefined &&
        g.next.call(h).value===obj && k.next().value===obj &&
        before.next===k.next",
    );
}

/// A parked generator still holds one guest frame across evaluations.
#[test]
fn frame_budget_survives_suspension() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        execute(&realm, "function* f(){}; var a=f();");
        let program = run(compile(
            &Local,
            "try{f()}catch(e){0}",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}

/// Deep guest activations grow only host-provided windows even when
/// every frame starts and resumes another generator.
#[test]
fn nested_generators_use_no_native_recursion() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            assert_eq!(
                execute(
                    &realm,
                    "function* f(n){ return n ? 1+f(n-1).next().value : 0 }
                f(256).next().value"
                ),
                Value::Number(256.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
