//! Reference evaluation and writes through public compilation and execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileError, CompileOptions, Goal, Policy, Realm, Value, compile};

fn check(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("failed to compile {source:?} with {error}"));
    for policy in [policy, Policy::permissive()] {
        let value = run(Realm::new(&Local, &policy).execute(&program))
            .unwrap_or_else(|error| panic!("failed to execute {source:?} with {error}"));
        assert_eq!(value, Value::Number(expected), "{source}");
    }
}

/// Nested assignments retain the original base and computed key even
/// when the right-hand side replaces both bindings.
#[test]
fn member_capture() {
    check(
        "let a = {x: 2}, b = a, k = 'x'; a[k] += (a = {}, k = 'y', a[k] = 5); b.x * 10 + a.y",
        75.0,
    );
    check(
        "let k = 0, a = {0: 7, 1: 3}; let n = a[k++]++ + ++a[k++]; n*1000 + a[0]*100 + a[1]*10 + k",
        11_842.0,
    );
}

/// A null base fails when the reference is read or written. A simple
/// assignment evaluates its right-hand side before that failure.
#[test]
fn null_reference() {
    for (op, expected) in [("=", 111.0), ("+=", 101.0), ("??=", 101.0)] {
        check(
            &format!("let n = 0; try {{ null[n++] {op} (n += 10); }} catch {{ n += 100; }} n"),
            expected,
        );
    }
}

/// Short-circuited assignments perform no write, even for an immutable
/// target. The selected branch returns the right-hand side's value.
#[test]
fn logical_writes() {
    check(
        "let n = 0; const x = 5, y = 0; x ||= ++n; x ??= ++n; y &&= ++n; n",
        0.0,
    );
    check(
        "let n = 0; const x = 5; try { x &&= ++n; } catch { n += x; } n",
        6.0,
    );
    check(
        "let a = {x: 0}, n = 0; a.x ??= ++n; let v = (a.x ||= n += 3); a.x * 100 + v * 10 + n",
        333.0,
    );
}

/// Grouping preserves an unresolved reference for typeof. A comma
/// expression retrieves the value, and a lexical TDZ remains observable.
#[test]
fn typeof_reference() {
    check("typeof ((absent)) === 'undefined' ? 1 : 0", 1.0);
    check("try { typeof (0, absent); } catch { 2; }", 2.0);
    check("try { typeof ((x)); let x; } catch { 3; }", 3.0);
}

/// Private writes retain the original receiver when the RHS or a
/// destructuring getter changes the binding that supplied it.
#[test]
fn private_target_capture() {
    check(
        "class C {
            #x=2;
            static run() {
                let a=new C(), old=a, b=new C();
                a.#x += (a=b, b.#x += 5);
                let n=old.#x*10+b.#x;
                a=old;
                ({ x: a.#x = 4 } = { get x(){ a=b; } });
                return n*100+old.#x*10+b.#x;
            }
        } C.run()",
        9747.0,
    );
}

/// Calls through a private field preserve this, including optional
/// chains. Nullish receivers and absent functions skip argument effects.
#[test]
fn private_optional_call() {
    check(
        r"class C {
            #x=2;
            #f=function(n){return this.#x+n};
            run() {
                let i=0;
                null?.#f(i++);
                let r=(this.#\u0066)(1) + this?.#f?.(3);
                this.#f = undefined;
                this.#f?.(i++);
                return r + i;
            }
        } new C().run()",
        8.0,
    );
}

/// Grouping an optional private member preserves its receiver. A comma
/// extracts the value, and a call outside the chain evaluates its arguments.
#[test]
fn grouped_private_call() {
    check(
        "class C {
            #f=function(){return this};
            run() {
                if ((this?.#f)() !== this || (0, this?.#f)() !== undefined) return 0;
                let n=0;
                try { (null?.#f)(++n); } catch(e) { if (e instanceof TypeError) n+=2; }
                return n;
            }
        } new C().run()",
        3.0,
    );
}

/// Distinct evaluations of the same class have distinct brands. A
/// failing compound read precedes RHS effects, while a plain store follows.
#[test]
fn private_brand_order() {
    check(
        "function make() { return class {
            #x=0;
            test(o) {
                if (#x in o || !(#x in this)) return 0;
                let n=0;
                try { o.#x = ++n; } catch(e) { if(e.name==='TypeError') n+=2; }
                try { o.#x += ++n; } catch(e) { if(e.name==='TypeError') n+=4; }
                return n;
            }
        } }
        let A=make(), B=make(); new A().test(new B())",
        7.0,
    );
}

/// Annex B call targets perform their own effects before `ReferenceError`.
/// The RHS and numeric conversion never run, even for compound updates.
#[test]
fn call_assignment() {
    for expression in [
        "((f())) = ++n",
        "f() += ++n",
        "f() **= ++n",
        "++(f())",
        "f()--",
        "(function(){return f})()() = (() => ++n)()",
        "f(...[]) <<= ++n",
    ] {
        check(
            &format!(
                "let n=0;
            function f(){{ ++n; return {{valueOf(){{++n}}}}; }}
            let E=ReferenceError; ReferenceError=null;
            try {{ {expression} }} catch(e) {{ if (e instanceof E) n+=3 }}
            n"
            ),
            4.0,
        );
    }
    check(
        "let n=0; function f(){throw 17} try{ f() = (++n) }catch(e){e+n}",
        17.0,
    );
    check("function f(){return {x:1}} (f().x) += 4", 5.0);
}

/// Only sloppy ordinary calls are allowed at direct update, assignment,
/// and loop targets. Strictness propagates into nested functions.
#[test]
fn forbidden_call_targets() {
    let policy = Policy::permissive();
    let options = CompileOptions::default();
    for source in [
        "'use strict'; function outer(){ function inner(){ f()++; } }",
        "function outer(){ 'use strict'; return () => ++f(); }",
        "class C { f(){ for(f() in []); } }",
        "(f()) &&= 0",
        "f() ||= 0",
        "f() ??= 0",
        "[f()] = []",
        "({x:f()=0} = {})",
        "for([f()] of []);",
        "f?.()++",
        "f?.x() = 0",
        "++(new f())",
        "f`` = 0",
        "import('x') = 0",
        "(0,f()) = 0",
        "for(await() && x of []);",
    ] {
        assert!(
            matches!(
                run(compile(&Local, source, options, &policy)),
                Err(CompileError::Syntax { .. })
            ),
            "{source}"
        );
    }
    for options in [
        CompileOptions {
            strict: true,
            ..options
        },
        CompileOptions {
            goal: Goal::Module,
            ..options
        },
    ] {
        assert!(matches!(
            run(compile(
                &Local,
                "function f(){ g() += 0 }",
                options,
                &policy
            )),
            Err(CompileError::Syntax { .. })
        ));
    }
}
