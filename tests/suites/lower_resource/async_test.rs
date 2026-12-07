//! Resource acquisition and cleanup in asynchronous contexts.
#![forbid(unsafe_code)]
#![cfg(test)]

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
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(run(realm.execute(&module)).unwrap(), Value::Undefined);
    assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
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
