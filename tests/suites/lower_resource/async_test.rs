//! Resource acquisition and cleanup in asynchronous contexts.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;

use jillclimb_bytecode::{Instruction, Target};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Goal, Policy, Program, Realm, Value, compile};

fn program(source: &str, goal: Goal) -> Program<Vec<u8>> {
    let options = CompileOptions {
        goal,
        ..CompileOptions::default()
    };
    run(compile(&Local, source, options, &Policy::default()))
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn check(source: &str) {
    let module = program(source, Goal::Module);
    let read = program("globalThis.result", Goal::Script);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(promise) = run(realm.execute(&module)).unwrap() else {
            panic!("missing module evaluation promise");
        };
        // Cleanup does not suspend here. Only module completion needs a job.
        assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
        assert_eq!(realm.promise_result(promise).unwrap(), None);
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(Value::Undefined)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

fn disposal_order(body: &str, initial: &str, final_order: &str) {
    let start = program(
        &format!(
            "let events = '', calls = 0, result;
             async function cleanup() {{ {body} }}
             cleanup().then(value => {{ result = value; ++calls; }});
             events += '|';
             calls === 0 ? events : null"
        ),
        Goal::Script,
    );
    let finish = program(
        "calls === 1 && result === true ? events : null",
        Goal::Script,
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let trace = |code: &Program<Vec<u8>>| {
            let Value::String(id) = run(pin!(realm.execute(code))).unwrap() else {
                panic!("unexpected cleanup completion");
            };
            realm
                .with_string(id, |text| String::from_utf16(text).unwrap())
                .unwrap()
        };
        assert_eq!(trace(&start), initial);
        let mut jobs = 0;
        while run(pin!(realm.run_next_job())).unwrap() {
            jobs += 1;
            assert!(jobs <= 8);
        }
        assert!(!realm.has_unhandled_rejection().unwrap());
        assert_eq!(trace(&finish), final_order);
    }
}

/// A synchronous throw from an async method combines with the pending
/// throw, skips suspension and still disposes earlier synchronous resources.
#[test]
fn direct_throw() {
    check(
        "let events=0;
         const reason={};
         const item={
             [Symbol.asyncDispose](){ events=10*events+this.v; throw reason; },
             get [Symbol.dispose](){ throw 9; }
         };
         try {
             using a={ [Symbol.dispose](){ events=10*events+3; } };
             await using b=item;
             events=1;
             b.v=2;
             item[Symbol.asyncDispose]=null;
             throw 7;
         } catch(e) {
             globalThis.result=events===123 && e.error===reason && e.suppressed===7;
         }",
    );
}

/// A non-callable async method must fail without accessing the sync
/// method. A failed acquisition and an unreached declaration cannot defer.
#[test]
fn failed_lookup() {
    check(
        "let read=false;
         const item={ [Symbol.asyncDispose]:1, get [Symbol.dispose](){ read=true; } };
         try {
             await using a=item, b=null;
         } catch(e) {
             globalThis.result=!read && e.name==='TypeError';
         }",
    );
    check(
        "let n=0;
         try {
             using first={ [Symbol.dispose](){ ++n; } };
             await using x={ [Symbol.asyncDispose]:null, [Symbol.dispose]:3 };
         } catch(e) {
             globalThis.result=n===1 && e.name==='TypeError';
         }",
    );
}

/// A throwing sync fallback rejects a promise. Both subsequent suppression
/// records preserve the original thrown identities and descriptor flags.
#[test]
fn throwing_fallback_defers_remaining_disposal() {
    disposal_order(
        "const body = {}, fallback = {}, first = {};
         function stored(object, key, value) {
             const d = Object.getOwnPropertyDescriptor(object, key);
             return d.value === value && d.writable && !d.enumerable && d.configurable;
         }
         try {
             using a = { [Symbol.dispose]() { events += 'A'; throw first; } };
             await using b = { [Symbol.dispose]() { events += 'B'; throw fallback; } };
             throw body;
         } catch (outer) {
             events += 'C';
             const inner = outer.suppressed;
             return outer instanceof SuppressedError && inner instanceof SuppressedError &&
                    stored(outer, 'error', first) && stored(outer, 'suppressed', inner) &&
                    stored(inner, 'error', fallback) && stored(inner, 'suppressed', body);
         }",
        "B|",
        "B|AC",
    );
}

/// An empty async resource defers the next synchronous disposer. An async
/// disposer in the same position is invoked before the first suspension.
#[test]
fn empty_resource_selects_the_await_boundary() {
    disposal_order(
        "{
             using a = { [Symbol.dispose]() { events += 'S'; } };
             await using b = null;
         }
         events += 'D';
         return true;",
        "|",
        "|SD",
    );
    disposal_order(
        "{
             await using a = { [Symbol.asyncDispose]() { events += 'A'; } };
             await using b = null;
         }
         events += 'D';
         return true;",
        "A|",
        "A|D",
    );
}

/// Synchronous disposers discard a returned thenable even in an async
/// scope or when invoked as a fallback for an absent async method.
#[test]
fn synchronous_returns_do_not_inspect_then() {
    disposal_order(
        "const value = { get then() { events += 'T'; throw 0; } };
         {
             await using a = { [Symbol.dispose]() { events += 'F'; return value; } };
             using b = { [Symbol.dispose]() { events += 'S'; return value; } };
         }
         events += 'D';
         return true;",
        "SF|",
        "SF|D",
    );
}

/// A directly throwing async disposer runs once. A pending empty resource
/// still defers the synchronous disposer without replacing the thrown value.
#[test]
fn throwing_async_method_preserves_pending_await() {
    for (empty, initial, end) in [
        ("", "ASC|", "ASC|"),
        ("await using c = undefined;", "A|", "A|SC"),
    ] {
        disposal_order(
            &format!(
                "try {{
                    using a = {{ [Symbol.dispose]() {{ events += 'S'; }} }};
                    await using b = {{ [Symbol.asyncDispose]() {{ events += 'A'; throw 5; }} }};
                    {empty}
                }} catch (reason) {{
                    events += 'C';
                    return reason === 5;
                }}"
            ),
            initial,
            end,
        );
    }
}

/// Modules, async functions and generator loops compile both outcomes of
/// the sync fallback. Synchronous-only scopes emit no await instruction.
#[test]
fn suspension_sites() {
    for (source, goal, asynchronous) in [
        ("{ using x=a, y=b; }", Goal::Script, 0),
        ("await using x=a, y=b;", Goal::Module, 2),
        (
            "async function f(){using a=x; if(a){f()} await using b=y;}",
            Goal::Script,
            1,
        ),
        (
            "async function* f(){for(await using a=x;a;)yield a;}",
            Goal::Script,
            1,
        ),
        (
            "for (await using a of it) {using b=a; continue;}",
            Goal::Module,
            1,
        ),
        ("for await (await using a of it) break;", Goal::Module, 1),
    ] {
        let code = program(source, goal);
        let mut fulfilled = 0;
        let mut rejected = 0;
        let mut waits = 0;
        for pc in 0..code.layout().instructions {
            let op = code.instruction(Target(pc)).unwrap();
            if let Instruction::DisposeResult {
                rejected: threw, ..
            } = op
            {
                if threw {
                    rejected += 1;
                } else {
                    fulfilled += 1;
                }
            } else if matches!(op, Instruction::Await { .. }) {
                waits += 1;
            }
        }
        assert_eq!(fulfilled, asynchronous, "{source}");
        assert_eq!(rejected, asynchronous, "{source}");
        assert_eq!(waits == 0, asynchronous == 0, "{source}");
    }
}
