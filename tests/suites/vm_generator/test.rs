//! Generator lifetime and guest resumptions through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};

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

fn check_type_error(realm: &Realm<'_, Local>, source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let err = run(realm.execute(&code)).unwrap_err();
    let ExecutionError::Exception(reason) = err else {
        panic!("{source} {err:?}");
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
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

/// If a return parks inside finally, the next request can finish it,
/// replace it, or throw into the surrounding handler at that exact yield.
#[test]
fn interrupt_suspended_return() {
    check(
        "const pending = {}, token = {}, replacement = {};
        let log = '';
        function* body() {
            try {
                try { yield token; log += 'continued' }
                finally {
                    const sent = yield pending;
                    if (sent !== token) throw 1;
                    log += 'resumed';
                }
            } catch (e) { log += 'caught'; return e }
        }
        function finish(key, value, expected) {
            const g = body(), first = g.next(), middle = g.return(pending);
            const last = g[key](value);
            return first.value === token && !first.done &&
                middle.value === pending && !middle.done &&
                last.value === expected && last.done && g.next().done;
        }
        finish('next', token, pending) && finish('return', replacement, replacement) &&
            finish('throw', token, token) && log === 'resumedcaught'",
    );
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

/// Closing a generator mid-key must leave both the private class scope and
/// the shadowing block. Only the return edge reaches this finally.
#[test]
fn close_in_private_class_key() {
    check(
        "let seen = '';
        function* events() {
            const value = 'outer';
            try {
                for (;;) {
                    try {
                        const value = 'inner';
                        (class { #field; [yield value]() {} });
                    } catch {}
                }
            } finally {
                seen += value;
            }
        }
        const it = events(), first = it.next(), last = it.return(42);
        for (const event of events()) break;
        first.value === 'inner' && last.done && last.value === 42 &&
            seen === 'outerouter'",
    );
}

/// Normal, throw and return edges join at the same depth even when a
/// derived class uses separate scopes for its name and private members.
#[test]
fn resume_in_derived_class_key() {
    check(
        "let seen = '';
        function* define() {
            const value = 'outer';
            try {
                const value = 'inner';
                class C extends Object { #x = 3; [yield value]() { return this.#x } }
                return new C().key();
            } finally {
                seen += value;
            }
        }
        const normal = define(), returned = define(), thrown = define();
        normal.next();
        returned.next();
        thrown.next();
        const first = normal.next('key'), second = returned.return(42);
        let caught;
        try { thrown.throw(7) } catch (e) { caught = e; }
        first.done && first.value === 3 && second.done && second.value === 42 &&
            caught === 7 && seen === 'outerouterouter'",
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
        check_type_error(&realm, source);
    }
    assert_eq!(execute(&realm, "g.next().done"), Value::Boolean(true));
}

/// All three generator methods validate the brand before execution state.
/// A rejected call leaves the receiver alone and uses the original `TypeError`.
#[test]
fn resumption_diagnostics() {
    let source = r#"
        const original = TypeError.prototype;
        TypeError = () => { throw 1 };
        const sent = { [Symbol.toPrimitive]() { throw 2 } };
        const brand = "generator method cannot resume an iterator helper";
        let last;
        function rejected(receiver, message) {
            for (const method of [g.next, g.return, g.throw]) {
                try { method.call(receiver, sent); return false }
                catch (e) {
                    if (e === last || Object.getPrototypeOf(e) !== original) return false;
                    const d = Object.getOwnPropertyDescriptor(e, 'message');
                    if (!d || d.value !== message || d.enumerable ||
                        !d.configurable || !d.writable) return false;
                    last = e;
                }
            }
            return true;
        }
        const g = (function* () {
            yield rejected(g, 'cannot resume a running generator');
            return sent;
        })();
        const helper = [7].values().map(x => rejected(helper, brand) ? x : 0);
        const joint = Iterator.concat([8]);
        Object.defineProperty(helper, Symbol.toStringTag, { get() { throw 3 } });
        g.next().value && g.next().value === sent && g.next().done &&
            rejected(helper, brand) && helper.next().value === 7 &&
            helper.next().done && rejected(helper, brand) &&
            rejected(joint, brand) && joint.next().value === 8
    "#;
    for policy in [Policy::default(), Policy::permissive()] {
        assert_eq!(
            execute(&Realm::new(&Local, &policy), source),
            Value::Boolean(true)
        );
    }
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

/// Normal delegation caches next, supplies one initial undefined argument
/// and exposes the exact yielded result without reading its value.
#[test]
fn delegate_results() {
    check(
        "var r={get value(){throw 99}}, n=0, args=0;
        var it={ [Symbol.iterator](){return this},
                 next(...xs){ if(this!==it)throw 77;
                    if (!n++){ args=xs.length; return r }
                    return {value:xs[0], done:true} } };
        function* f(){ return 2 + (yield* it) }
        var g=f(), a=g.next(123);
        it.next=function(){throw 44};
        var b=g.next(40);
        a===r && args===1 && b.value===42 && b.done && n===2",
    );
}

/// A delegated throw can complete the expression normally. A delegated
/// return with done false suspends again and can later take a different path.
#[test]
fn delegate_abrupt() {
    check(
        "var r={ done: false }, seen=0;
        var it={ [Symbol.iterator](){return this}, next(){return r} };
        function* f(){try{return 10+(yield* it)}finally{++seen}}
        var g=f(), a=g.next();
        it.return=function(v){if(this!==it)throw 77;
            if(v===3)return r; return {value:v+1,done:true} };
        it.throw=function(v){return {value:v,done:true}};
        var b=g.return(3), c=g.throw(5), h=f(); h.next();
        var d=h.return(8);
        a===r && b===r && c.done && c.value===15 && d.done && d.value===9 && seen===2",
    );
}

/// A missing throw first closes the delegate with no arguments. Failures
/// from the delegate's own next call bypass this protocol handler.
#[test]
fn missing_delegate_throw() {
    check(
        "var it={ [Symbol.iterator](){return this}, next(){return {}},
            return(...xs){throw xs.length+12} };
        function* f(){yield* it}
        var g=f(), caught=0; g.next();
        try{g.throw(99)}catch(e){caught=e}
        it.next=function(){throw 3};
        it.throw=function(){throw 8};
        try{f().next()}catch(e){caught+=e}
        g.next().done && caught===15",
    );
}

/// Abrupt return from a delegated yield in a nested pattern closes live
/// iterators from the inside out, then runs the surrounding finalizer.
#[test]
fn delegated_pattern_cleanup() {
    check(
        "var n=0;
        function* a(){try{yield undefined}finally{n=n*10+1}}
        function* b(){try{yield a()}finally{n=n*10+2}}
        function* inner(){yield 4}
        function* f(){try{let [[x=yield*inner()]]=b()}finally{n=n*10+3}}
        var g=f(), a1=g.next(), a2=g.return(20);
        a1.value===4 && a2.value===20 && a2.done && n===123",
    );
}

/// Without a delegated return method the sent value returns unchanged.
/// A missing throw method and non-object steps both produce `TypeError`.
#[test]
fn delegate_protocol_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    execute(
        &realm,
        "var it={ [Symbol.iterator](){return this}, next(){return {}} };
        function* f(){return 10+(yield* it)}
        var g=f(), h=f(); g.next(); h.next();",
    );
    assert_eq!(execute(&realm, "g.return(9).value"), Value::Number(9.0));
    for source in ["h.throw(3)", "it.next=function(){return 2}; f().next()"] {
        check_type_error(&realm, source);
    }
    assert_eq!(execute(&realm, "h.next().done"), Value::Boolean(true));
}

/// Borrowed methods on a dynamically created generator keep distinct
/// return and throw completions across a yield in the same finalizer.
#[test]
fn borrowed_completions() {
    check(
        "const make = (function*(){}).constructor;
         const f = make('x', 'try { yield 1 } finally { yield x }');
         const a = f(2), b = f(3), value = {}, reason = {};
         const next = a.next, finish = b.return, fail = a.throw;
         const first = next.call(a), second = next.call(b);
         const x = finish.call(a, value), y = fail.call(b, reason);
         let caught;
         try { next.call(b) } catch (e) { caught = e }
         const last = next.call(a);
         !first.done && first.value === 1 && !second.done && second.value === 1
             && !x.done && x.value === 2 && !y.done && y.value === 3
             && last.done && last.value === value && caught === reason && next.call(b).done",
    );
}
