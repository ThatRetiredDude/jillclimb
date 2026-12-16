//! Guest-initiated compilation through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, Fault, Host, Limit,
    Policy, Program, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

struct Denied;

impl Host for Denied {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}
impl ExtensionHost for Denied {}
jillclimb_host::implement_storage!(Denied);

fn code(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = code(source);
    run(std::pin::pin!(realm.execute(&code))).unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// Legacy access is invocation-local. Eval frames do not become callers,
/// and borrowing a getter cannot expose a strict function's activation.
#[test]
fn legacy_function_access() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = r#"
        function inner(n) {
            if (n === 1 && !inner(2)) return false;
            let args = inner.arguments;
            if (args.length !== 1 || args[0] !== n) return false;
            args[0] = 8;
            return inner.caller === (n === 2 ? inner : outer) && inner.arguments[0] === n;
        }
        function outer() { return eval("inner(1)"); }
        function read() { return read.caller; }
        function strict() { "use strict"; let caller = read(); return caller; }
        function throws(getter, target) {
            try { getter.call(target); return false; }
            catch (e) { return e instanceof TypeError; }
        }
        let get = Object.getOwnPropertyDescriptor(inner, "arguments").get;
        outer() && inner.caller === null && inner.arguments === null &&
            strict() === null && throws(get, strict) && throws(get, () => 1) &&
            throws(get, Object) && throws(get, 0)
    "#;
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Direct eval requires both an identifier reference and intrinsic identity.
/// Parentheses and escapes preserve it. Optional calls and aliases do not.
#[test]
fn eval_identity() {
    for (expression, expected) in [
        ("eval('x')", 7.0),
        ("(eval)('x')", 7.0),
        (r"ev\u0061l('x')", 7.0),
        ("eval?.('x')", 3.0),
        ("(0,eval)('x')", 3.0),
        ("alias('x')", 3.0),
        ("globalThis.eval('x')", 3.0),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        let source =
            format!("let x=3; function f(){{let x=7; let alias=eval; return {expression}}} f()");
        assert_eq!(
            eval(&realm, &source),
            Value::Number(expected),
            "{expression}"
        );
    }
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, "function f(eval){return eval(5)} f(x=>x+1)"),
        Value::Number(6.0)
    );
}

/// Spread evaluates the complete argument list before reading the source.
/// Intrinsic identity and lexical strictness are shared with ordinary calls.
#[test]
fn eval_spread() {
    for source in [
        "function f(){let q=42;return eval(...['q'])} f()===42",
        "function f(){let x=3;return eval(...['x'],x=42)} f()===42",
        "function f(){let x=17;return (eval)(...[],...['x'])} f()===17",
        "function f(eval){return eval(...[40,2])} f((a,b)=>a+b)===42",
        "let x=3;function f(){let x=17;return eval?.(...['x'])} f()===3",
        "let x=3;function f(){let x=17;return (0,eval)(...['x'])} f()===3",
        "function f(){'use strict';eval(...['var q=7']);return typeof q==='undefined'} f()",
        "function f(){eval(...['var q=7']); return q===7 && delete q} f()",
        "let failed=false;try{eval('return',...null)}catch(e){failed=e instanceof TypeError} failed",
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
    let realm = Realm::new(&Denied, &Policy::permissive());
    let source = "eval(...[])===undefined && eval(...[1,'source'])===1";
    assert_eq!(
        run(realm.execute(&code(source))).unwrap(),
        Value::Boolean(true)
    );
}

/// A paused call retains its eval identity, arguments and lexical strictness.
/// Restoring those operands cannot grant compilation or replenish parse work.
#[test]
fn parked_eval_arguments() {
    let resume = code("let end = it.next(); end.done && end.value");
    for (directive, callee, expected) in [
        ("", "eval", 42.0),
        ("'use strict';", "(eval)", 142.0),
        ("", "(0, eval)", 7.0),
    ] {
        let setup = code(&format!(
            r"
            globalThis.x = 6;
            let args = ['var v = 1; x + v'];
            function* f() {{
                {directive}
                let x = 41;
                try {{
                    const n = {callee}(...args, yield 9);
                    return typeof v === 'undefined' ? n + 100 : n;
                }} catch (e) {{ return -1; }}
            }}
            let it = f(), start = it.next();
            globalThis.eval = () => -2;
            args[0] = '-3';
            !start.done && start.value === 9
            "
        ));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let live = Realm::new(&Local, &policy);
                assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
                let mut out = Output::new(encoding);
                let checkpoint = live.snapshot(&mut out).unwrap();
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                for realm in [&live, &restored] {
                    assert_eq!(
                        run(realm.execute(&resume)).unwrap(),
                        Value::Number(expected)
                    );
                }
                let denied = run(Realm::restore(
                    &Denied,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                assert!(matches!(
                    run(denied.execute(&resume)),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::StringCompilation
                    )))
                ));
                let used = checkpoint.budget().used(Resource::ParseWork);
                policy.set(Resource::ParseWork, Limit::Finite(used));
                let restricted = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                assert!(matches!(
                    run(restricted.execute(&resume)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
                ));
            }
        }
    }
}

/// Sloppy eval may create deletable caller variables. Strict eval and all
/// lexical declarations stay local. A closure can retain the resulting scope.
#[test]
fn eval_bindings() {
    for source in [
        "eval('var x=3'); x === 3 && delete x",
        "eval('let x=3'); typeof x === 'undefined'",
        "function f(){eval('var x=7'); return x === 7 && delete x} f()",
        "function f(){'use strict'; eval('var x=4'); return typeof x==='undefined'} f()",
        r#"function f(){eval("'use strict';var x=4");return typeof x==='undefined'} f()"#,
        r#"function f(){eval("eval('var x=1')");return x===1} f()"#,
        "function F(){const arrow=()=>eval('new.target'); return arrow()} new F()===F",
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            "let add = eval('let count=3; () => ++count'); add()"
        ),
        Value::Number(4.0)
    );
    assert_eq!(eval(&realm, "add()"), Value::Number(5.0));
}

/// Sloppy eval creates variables in the active variable environment.
/// Default parameter captures survive same-named body declarations.
#[test]
fn eval_parameter_environments() {
    for source in [
        "function f(x=1,get=()=>x){eval('var x=7');return x+get()} f()===8",
        "function f(x=eval('var q=3;q'),get=()=>q){var q=5;return x+get()+q} f()===11",
        "function f(x){eval('var x=3');return arguments[0]} f(1)===3",
        "function f(x=1){eval('var x=3');return arguments[0]} f(2)===2",
        "function C(){return eval('()=>new.target')} let f=new C(); f()===C",
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Lexical conflicts take precedence over prohibited global functions. Neither
/// rejection may install a var or replace an accessor from the same eval.
#[test]
fn eval_global_declarations_commit_together() {
    let source = "
        let taken = 7, reads = 0;
        const getter = () => ++reads;
        Object.defineProperty(globalThis, 'old', {get: getter, configurable: true});
        const allowed = 'var fresh; function old() { return 42; }';
        const forbidden = allowed + ' function Infinity() {}';
        function rejected(source, error) {
            try { (0, eval)(source); return false; }
            catch (e) {
                return e instanceof error && taken === 7 && reads === 0 &&
                    !('fresh' in globalThis) &&
                    Object.getOwnPropertyDescriptor(globalThis, 'old').get === getter;
            }
        }
        const intact = rejected(forbidden + ' var taken;', SyntaxError) &&
            rejected(forbidden, TypeError);
        (0, eval)(allowed);
        intact && reads === 0 && old() === 42 &&
            Object.getOwnPropertyDescriptor(globalThis, 'fresh').configurable";
    for policy in [Policy::default, Policy::permissive] {
        let realm = Realm::new(&Local, &policy());
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// Guest syntax errors and throws reach the caller's handler. A declaration
/// conflict leaves earlier names in the same eval prologue unpublished.
#[test]
fn eval_errors() {
    for source in [
        "eval('return 1')",
        "eval('var y; for (async of []) {}')",
        "(0,eval)('var y; for (x + 1 in {}) {}')",
        "Function('var y; ({secret = 1})')",
        "let x=1;eval('var y;var x')",
        "function f(){ let x=1; eval('var y;var x') } f()",
        "function f(x=eval('var y'), y=1){} f()",
        "eval('new.target')",
        "Function('/*','*/ ) {')",
        "Function('p){};function other(', 'return p')",
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        let result = run(realm.execute(&code(source)));
        let Err(ExecutionError::Exception(error)) = result else {
            panic!("{source}: {result:?}")
        };
        assert_eq!(
            realm.error_kind(error).unwrap(),
            Some(ErrorKind::Syntax),
            "{source}"
        );
        assert_eq!(
            eval(&realm, "'y' in globalThis"),
            Value::Boolean(false),
            "{source}"
        );
    }
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            "function f(){try{eval('throw 21')}catch(e){return e*2}} f()"
        ),
        Value::Number(42.0)
    );
}

/// Eval declarations pass through catch parameters. Initializers assign
/// through the catch, but hoisted functions replace the outer variable.
#[test]
fn eval_catch_bindings() {
    for source in [
        "let got;
         try {throw 1} catch (x) {eval('var x=2'); got=x}
         got===2 && x===undefined && delete x && !('x' in globalThis)",
        "function f() {
           try {throw [1]} catch ([x]) {eval('var x=2'); if (x!==2) return false}
           let ok=x===undefined && delete x;
           try {x} catch (e) {return ok && e instanceof ReferenceError}
         } f()",
        "let got;
         try {throw {x:4}} catch ({x}) {eval('function x(){return x}'); got=x}
         got===4 && x()===4 && delete x",
        "function f(x) {
           try {throw 3} catch (x) {eval('function x(){return x}'); if (x!==3) return false}
           return x===arguments[0] && x()===3 && !delete x
         } f(1)",
        "let got;
         try {throw 4} catch (x) {eval('{function x(){return 8}}'); got=x}
         got===4 && x()===8 && delete x",
        "let tdz;
         try { try {throw {}} catch ({x=eval('var x=2')}) {} }
         catch (e) {tdz=e instanceof ReferenceError}
         tdz && x===undefined && delete x",
        "try {throw 0} catch {eval('var x=3')} x===3 && delete x",
    ] {
        let program = code(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap(),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// A catch parameter cannot hide a lexical conflict. Strict eval keeps
/// its own variable scope even when the catch parameter has the same name.
#[test]
fn eval_catch_conflicts() {
    for source in [
        "let ok;
         {let x; try {throw 1} catch (x) {
            try {eval('var y; var x=2')}
            catch (e) {ok=e instanceof SyntaxError && x===1}
         }} ok && !('y' in globalThis)",
        "let ok; try {throw 1} catch (x) {
           {let x; try {eval('function x(){}')} catch (e) {ok=e instanceof SyntaxError}}
         } ok && !('x' in globalThis)",
        "let ok; try {throw 1} catch (x) {
           ok=eval(\"'use strict';var x=2;x\")===2 && x===1
         } ok && !('x' in globalThis)",
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Dynamic functions capture only the global environment. They retain their
/// specified source spelling without creating a binding named anonymous.
#[test]
fn function_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "let x=7; function make(){let x=11; return new Function('y','return x+y')} let f=make(); f(5)";
    assert_eq!(eval(&realm, source), Value::Number(12.0));
    for source in [
        "f.name==='anonymous' && f.length===1",
        r"f.toString()==='function anonymous(y\n) {\nreturn x+y\n}'",
        "Function('return typeof anonymous')()==='undefined'",
        "Function()()===undefined",
        "Function(3)()===undefined",
        "Function('x //param','return x //body')(6)===6",
        "Function('x /*','*/','return x')(6)===6",
        "globalThis.anonymous=3; Function('return anonymous')()===3",
        "let C=Function('return new.target'); new C()===C",
    ] {
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Conversion observes the string hint and reads the body only after
/// every parameter has completed. A nested constructor shares the stack.
#[test]
fn ordered_constructor_conversions() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = r"
        let phase = 0;
        let first = {
            get toString() {
                phase = 1;
                return function() { phase = 2; return this };
            },
            valueOf() {
                if (phase !== 2) throw 1;
                phase = 3;
                return 'x';
            }
        };
        let second = {
            [Symbol.toPrimitive](hint) {
                if (phase !== 3 || hint !== 'string') throw 2;
                phase = 4;
                return 'y';
            }
        };
        let body = {
            toString() {
                if (phase !== 4) throw 3;
                phase = 5;
                return Function('return 1')() === 1 ? 'return x+y' : '';
            }
        };
        Function(first,second,body)(7,2) === 9 && phase === 5
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// An abrupt or unstringifiable argument stops later effects, even on
/// hosts that deny compilation. No code has been compiled at that point.
#[test]
fn constructor_conversion_failures() {
    let source = r"
        let called = 0;
        let body = { toString() { called++; return '0' } };
        let first = { toString() { throw 42 } };
        let caught = false;
        try { Function(first,body) } catch(e) { caught = e === 42 }
        try { Function(Symbol(),body) } catch(e) { called += 20 }
        caught && called === 20
    ";
    let realm = Realm::new(&Denied, &Policy::default());
    assert_eq!(
        run(realm.execute(&code(source))).unwrap(),
        Value::Boolean(true)
    );
}

/// `BigInt` primitives use the original decimal formatter even after guest
/// mutation of the public method, including when produced by a callback.
#[test]
fn constructor_integer_spelling() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = r"
        BigInt.prototype.toString = () => 'wrong';
        let body = { toString() { return 9876543210123456789n } };
        Function(body).toString() === 'function anonymous(\n) {\n9876543210123456789\n}'
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// A dynamic generator uses its own intrinsic and can suspend and
/// resume across top-level evaluations without recompiling its body.
#[test]
fn generator_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = r#"
        let G = (function*(){}).constructor;
        let f = G('x', 'return x + (yield eval("x"))');
        let iter = f(5);
        f.name === 'anonymous' && f.length === 1 && iter.next().value === 5
    "#;
    assert_eq!(eval(&realm, source), Value::Boolean(true));
    assert_eq!(eval(&realm, "iter.next(17).value"), Value::Number(22.0));
}

/// The async constructors parse their respective grammars, preserve the
/// generated source and produce non-constructible function objects.
#[test]
fn async_constructors() {
    let source = r"
        let A = (async () => {}).constructor;
        let G = (async function*(){}).constructor;
        let f = new A('x', 'return await x');
        let g = G('x', 'yield await x');
        let errors = 0;
        try { new f() } catch(e) { if (e instanceof TypeError) ++errors }
        try { new g() } catch(e) { if (e instanceof TypeError) ++errors }
        try { A('await', '') } catch(e) { if (e instanceof SyntaxError) ++errors }
        try { G('yield', '') } catch(e) { if (e instanceof SyntaxError) ++errors }
        errors === 4 && f.name === 'anonymous' && g.name === 'anonymous' &&
            f.length === 1 && g.length === 1 &&
            !('prototype' in f) && g.prototype !== G().prototype &&
            Object.getPrototypeOf(f) === A.prototype &&
            Object.getPrototypeOf(g) === G.prototype &&
            Object.getPrototypeOf(g.prototype) === G.prototype.prototype &&
            f.toString() === 'async function anonymous(x\n) {\nreturn await x\n}' &&
            g.toString() === 'async function* anonymous(x\n) {\nyield await x\n}'
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// A primitive from a newTarget getter selects the corresponding hidden
/// intrinsic after syntax checking, even across a nested constructor call.
#[test]
fn async_constructor_prototypes() {
    let source = r"
        let A = (async () => {}).constructor;
        let G = (async function*(){}).constructor;
        let t = Function.bind(null);
        let calls = 0;
        Object.defineProperty(t, 'prototype', {get() {
            if (this !== t) throw 1;
            calls++;
            return G().length;
        }});
        let rejected = false;
        try { Reflect.construct(A, ['await', ''], t) }
        catch(e) { rejected = e instanceof SyntaxError && calls === 0 }
        let a = Reflect.construct(A, [], t);
        let g = Reflect.construct(G, [], t);
        rejected && calls === 2 && Object.getPrototypeOf(a) === A.prototype &&
            Object.getPrototypeOf(g) === G.prototype
    ";
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// The target's getter runs after conversion and syntax checking. A
/// thrown value aborts creation and a primitive selects the intrinsic.
#[test]
fn dynamic_target_prototype() {
    let source = r"
        let t = (function(){}).bind(null);
        let count = 0;
        let body = { toString() { count++; return 'return 3' } };
        Object.defineProperty(t, 'prototype', { get() {
            if (this !== t) throw -1;
            count += 10;
            if (count === 11) throw 777;
            return false;
        } });
        let first = false;
        try { Reflect.construct(Function, ['return )'], t) }
        catch(e) { first = e instanceof SyntaxError && count === 0 }
        let second = false;
        try { Reflect.construct(Function, [body], t) }
        catch(e) { second = e === 777 && count === 11 }
        let f = Reflect.construct(Function, [body], t);
        first && second && count === 22 && f() === 3 &&
            Object.getPrototypeOf(f) === Function.prototype
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// Revocation blocks a fallback to the new target's realm. An explicit
/// prototype needs no realm lookup, even if its getter revokes the proxy.
#[test]
fn revoked_dynamic_target() {
    let source = r"
        for (const value of [null, {}]) {
            const proxy = Proxy.revocable(function(){}, {
                get(_, name) {
                    if (name !== 'prototype') throw 1;
                    proxy.revoke();
                    return value;
                }
            });
            const make = () => Reflect.construct(Function, ['return 42'], proxy.proxy);
            if (value === null) {
                try { make(); throw 2; }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            } else {
                const fn = make();
                if (Object.getPrototypeOf(fn) !== value || fn() !== 42) throw 3;
            }
            try { make(); throw 4; }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        const pair = Proxy.revocable(function(){}, {});
        const bound = pair.proxy.bind(null);
        pair.revoke();
        try { Reflect.construct(Function, [], bound); throw 5; }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        Function('return 7')() === 7
    ";
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Recursive prototype getters can construct and run more functions.
/// Each caller receives its own verified image and original source.
#[test]
fn nested_dynamic_prototypes() {
    let source = r"
        let proto = {};
        let count = 0;
        function make(depth) {
            let t = (function(){}).bind(null);
            Object.defineProperty(t, 'prototype', {get() {
                count++;
                if (depth && make(depth-1)() !== depth-1) throw -1;
                return proto;
            }});
            return Reflect.construct(Function, ['return ' + depth], t);
        }
        let f = make(12);
        count === 13 && f() === 12 && Object.getPrototypeOf(f) === proto
    ";
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Only an executing host can grant string compilation. Non-string eval
/// arguments are returned unchanged even with the capability disabled.
#[test]
fn isolated_capabilities() {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in [
            "try {eval('42')} catch(e){-1}",
            "try {eval(...['42'])} catch(e){-1}",
            "eval?.(...['42'])",
            "(0,eval)('42')",
            "Function('return 42')()",
            "new Function('return 42')()",
            "(async () => {}).constructor('return 1'); 42",
            "(async function*(){}).constructor('yield 1'); 42",
        ] {
            let compiled = code(source);
            let denied = Realm::new(&Denied, &policy);
            let enabled = Realm::new(&Local, &policy);
            assert!(
                matches!(
                    run(denied.execute(&compiled)),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::StringCompilation
                    )))
                ),
                "{source}"
            );
            assert_eq!(
                run(enabled.execute(&compiled)).unwrap(),
                Value::Number(42.0),
                "{source}"
            );
        }
        let realm = Realm::new(&Denied, &policy);
        assert_eq!(
            run(realm.execute(&code("eval(73)"))).unwrap(),
            Value::Number(73.0)
        );
        assert_eq!(
            run(realm.execute(&code("(0,eval)()"))).unwrap(),
            Value::Undefined
        );
    }
}

/// Evaluation cannot catch a depleted compilation allowance or replenish
/// the depth limit by starting a nested script.
#[test]
fn uncatchable_eval_quotas() {
    let program = code("try {eval('42')} catch(e){1}");
    for (resource, limit) in [
        (Resource::ParseWork, 0),
        (Resource::CompileWork, 0),
        (Resource::Frames, 1),
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let realm = Realm::new(&Local, &policy);
        assert!(
            matches!(run(realm.execute(&program)),Err(ExecutionError::Fault(Fault::Exhausted(r))) if r==resource)
        );
    }
}

/// Parsing numeric literals during eval and Function creation must leave
/// room for callers and preserve rounding and short-circuit evaluation.
#[test]
fn dynamic_literals_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                for (source, expected) in [
                    ("Function('return (false && absent || (1,2,42))')()", 42.0),
                    ("eval('true ? +1.00000000000000012 : 2')", 1.0_f64.next_up()),
                ] {
                    let realm = Realm::new(&Local, &policy);
                    let program = code(source);
                    let result = run(std::pin::pin!(realm.execute(&program))).unwrap();
                    assert_eq!(result, Value::Number(expected));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Nested eval and guest calls share a bounded native stack regardless
/// of guest depth, including when voluntary quotas are disabled.
#[test]
fn nested_evaluation() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            let source = "function f(n){if(n===0)return 0;return eval('f(n-1)')+1} f(600)";
            assert_eq!(eval(&realm, source), Value::Number(600.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A dynamic async function captures the global environment. Await resumes
/// with its own arguments and direct eval before the caller's reaction job.
#[test]
fn dynamic_async_jobs() {
    let source = r#"
        let x = 2, result = 0;
        function make() {
            let x = -1;
            let A = (async () => {}).constructor;
            return A('y', 'let t = await y; return eval("x+t")');
        }
        make()(40).then(v => result = v);
        result
    "#;
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Number(0.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "result"), Value::Number(0.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(eval(&realm, "result"), Value::Number(42.0));
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Reusing compiled code cannot transfer an eval grant between realms.
/// Denial in a continuation escapes guest catch and rejection handlers.
#[test]
fn job_uses_current_eval_grant() {
    let program = code(
        r"
        var answer = 0;
        Promise.resolve().then(() => {
            try { answer = eval('21 * 2'); }
            catch (e) { answer = -1; }
        }).catch(() => { answer = -2; });
        answer;
        ",
    );
    let policy = Policy::permissive();
    let allowed = Realm::new(&Local, &policy);
    assert_eq!(run(allowed.execute(&program)).unwrap(), Value::Number(0.0));
    while run(allowed.run_next_job()).unwrap() {}
    assert_eq!(eval(&allowed, "answer"), Value::Number(42.0));

    let denied = Realm::new(&Denied, &policy);
    assert_eq!(run(denied.execute(&program)).unwrap(), Value::Number(0.0));
    assert!(matches!(
        run(denied.run_next_job()),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::StringCompilation
        )))
    ));
}

/// An eval-created closure keeps its private brand across restore. New
/// eval calls must obey the receiving host's capability and remaining budget.
#[test]
fn restored_eval_closure() {
    let setup = code(
        "let make = () => class {
             #n = 1;
             static read = eval('o => #n in o && ++o.#n');
             capture() { return eval('o => #n in o && ++o.#n') }
         };
         let C=make(), D=make(), a=new C, b=new D, read=C.read, alias=read;",
    );
    let invoke = code("read===alias && !read(b) && alias(a)===2");
    let fresh = code("try { a.capture()(a) } catch(e) { -1 }");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for mut policy in [Policy::default(), Policy::permissive()] {
            let original = Realm::new(&Local, &policy);
            run(original.execute(&setup)).unwrap();
            let mut out = Output::new(encoding);
            let checkpoint = original.snapshot(&mut out).unwrap();
            let denied = run(Realm::restore(
                &Denied,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            let work = checkpoint.budget().used(Resource::ParseWork);
            policy.set(Resource::ParseWork, Limit::Finite(work));
            let restricted = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for realm in [&original, &restricted] {
                assert_eq!(run(realm.execute(&invoke)).unwrap(), Value::Boolean(true));
            }
            assert_eq!(run(denied.execute(&invoke)).unwrap(), Value::Boolean(true));
            assert_eq!(run(original.execute(&fresh)).unwrap(), Value::Number(3.0));
            assert!(matches!(
                run(denied.execute(&fresh)),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::StringCompilation
                )))
            ));
            assert!(matches!(
                run(restricted.execute(&fresh)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
            ));
        }
    }
}

/// Only direct eval inherits the enclosing constructor and private names.
/// Unknown private names must fail before any evaluation side effects.
#[test]
fn eval_inherits_derived_constructor_through_arrow() {
    let program = code(
        r#"
        let trace = '';
        class Base {
            constructor(n) { this.value = n; trace += 'B'; }
        }
        class Child extends Base {
            #n = (trace += 'F', 2);
            #next = 7;
            constructor() {
                try { (0, eval)('super(99)'); }
                catch (e) { if (!(e instanceof SyntaxError)) throw e; trace += 'S'; }
                const receiver = (() => eval('super(33)'))();
                this.same = receiver === this && eval('new.target') === Child;
            }
            sum() {
                try { eval("trace += 'X'; this.#other"); }
                catch (e) { if (!(e instanceof SyntaxError)) throw e; trace += 'P'; }
                return eval('this.#n + this.#next + this.value');
            }
        }
        const child = new Child();
        child.same && child.sum() === 42 && trace === 'SBFP'
    "#,
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A rejected eval or constructor cannot publish declarations or execute
/// its body. Fresh `SyntaxError` objects and their aliases survive restore.
#[test]
fn guest_grammar_errors() {
    let setup = code(
        r#"
        let intrinsic = SyntaxError, effect = 0, log = "";
        let first, second, third, alias;
        SyntaxError = function () { throw 33 };
        try {
            eval("effect = 1; var planted; for (async of []) {}");
        } catch (e) { first = alias = e }
        try {
            (0, eval)("effect = 2; for (secret?.async of []) {}");
        } catch (e) { second = e }
        try {
            Function(
                { toString() { log += "P"; return "x" } },
                { toString() { log += "B"; return "effect = 3; ({secret = 1})" } }
            );
        } catch (e) { third = e }
        effect === 0 && !Object.hasOwn(globalThis, 'planted') && log === "PB"
    "#,
    );
    let check = code(
        r#"
        function check(error, text) {
            let descriptor = Object.getOwnPropertyDescriptor(error, "message");
            return Object.getPrototypeOf(error) === intrinsic.prototype
                && descriptor.value === text && !descriptor.enumerable
                && descriptor.writable && descriptor.configurable;
        }
        alias === first && first !== second && first !== third && second !== third
            && check(first, "for-of: parenthesize 'async' to use it as the loop target")
            && check(second, "loop target must be assignable")
            && check(third, "shorthand defaults belong in destructuring patterns")
    "#,
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut out = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &Denied,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            assert_eq!(run(restored.execute(&check)).unwrap(), Value::Boolean(true));
            assert!(matches!(
                run(restored.execute(&code("try { eval('({secret=1})') } catch (e) { 0 }"))),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::StringCompilation
                )))
            ));
        }
    }
}

/// A shorthand in a pattern initializes its binding. Parentheses, escapes
/// and a property named async prevent the bare loop-head restriction.
#[test]
fn contextual_loop_heads() {
    let program = code(
        r"
        let async = 0, obj = {}, x;
        for ((async) of [1]) {}
        for (obj.async of [2]) {}
        for (\u0061sync of [3]) {}
        for ({x = 4} of [{}]) {}
        let ok = async === 3 && obj.async === 2 && x === 4;
        for (async in {k:5}) {}
        for (async of => 0; false;) {}
        async function listen() { for await (async of []) {} }
        function* g() { [x = yield ({x = 9} = {})] = []; }
        const it = g();
        ok && async === 'k' && !it.next().done && x === 9 && it.next(42).done && x === 42
    ",
    );
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Exhaustion during a rejected eval or its diagnostic is uncatchable.
/// Exactly the fuel the unrestricted evaluation spent suffices on replay.
#[test]
fn grammar_failure_cost() {
    let program = code("try { eval('({secret=1})') } catch (e) { e instanceof SyntaxError }");
    for mut policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        let cost = saved.budget().used(Resource::Fuel);
        for limit in [0, cost - 1, cost] {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let realm = Realm::new(&Local, &policy);
            let task = realm.execute(&program);
            if limit == cost {
                assert_eq!(run(task).unwrap(), Value::Boolean(true));
            } else {
                assert!(jillclimb_host::poll(task).is_pending());
            }
        }
    }
}

/// Escaped keyword diagnostics translate UTF-8 parser positions into
/// guest UTF-16 offsets and retain only the offending token.
#[test]
fn escaped_keyword_location() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(
        eval(
            &realm,
            r#"
        const token = 'th\\u{69}s';
        const text = '/* secret π🪻\ud800 */ [' + token + '] = []';
        try { eval(text); false }
        catch (e) {
            e instanceof SyntaxError &&
            e.message === "escape sequence in reserved word '" + token + "'"
        }"#
        ),
        Value::Boolean(true)
    );
}
