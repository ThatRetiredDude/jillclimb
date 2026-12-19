//! Resource acquisition and cleanup in asynchronous contexts.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;

use jillclimb::{CompileOptions, Goal, Policy, Program, Realm, Value, ValueHandle, compile};
use jillclimb_bytecode::{Instruction, Target};
use jillclimb_host::{Local, run};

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
    let read = program(include_str!("async_cases/check.js"), Goal::Script);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let ValueHandle::Object(promise) = run(realm.execute_value(&module)).unwrap() else {
            panic!("missing module evaluation promise");
        };
        // Cleanup does not suspend here. Only module completion needs a job.
        assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
        assert_eq!(realm.promise_result(promise).unwrap(), None);
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(ValueHandle::Undefined)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

fn disposal_order(body: &str, initial: &str, final_order: &str) {
    let start = program(
        &format!(
            include_str!("async_cases/disposal_order.js.in"),
            body = body
        ),
        Goal::Script,
    );
    let finish = program(include_str!("async_cases/disposal_order.js"), Goal::Script);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let trace = |code: &Program<Vec<u8>>| {
            let ValueHandle::String(id) = run(pin!(realm.execute_value(code))).unwrap() else {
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
    check(include_str!("async_cases/direct_throw.js"));
}

/// A non-callable async method must fail without accessing the sync
/// method. A failed acquisition and an unreached declaration cannot defer.
#[test]
fn failed_lookup() {
    check(include_str!("async_cases/failed_lookup.js"));
    check(include_str!("async_cases/failed_lookup_2.js"));
}

/// A throwing sync fallback rejects a promise. Both subsequent suppression
/// records preserve the original thrown identities and descriptor flags.
#[test]
fn throwing_fallback_defers_remaining_disposal() {
    disposal_order(
        include_str!("async_cases/throwing_fallback_defers_remaining_disposal.js"),
        "B|",
        "B|AC",
    );
}

/// An empty async resource defers the next synchronous disposer. An async
/// disposer in the same position is invoked before the first suspension.
#[test]
fn empty_resource_selects_the_await_boundary() {
    disposal_order(
        include_str!("async_cases/empty_resource_selects_the_await_boundary.js"),
        "|",
        "|SD",
    );
    disposal_order(
        include_str!("async_cases/empty_resource_selects_the_await_boundary_2.js"),
        "A|",
        "A|D",
    );
}

/// Synchronous disposers discard a returned thenable even in an async
/// scope or when invoked as a fallback for an absent async method.
#[test]
fn synchronous_returns_do_not_inspect_then() {
    disposal_order(
        include_str!("async_cases/synchronous_returns_do_not_inspect_then.js"),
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
        (
            include_str!("async_cases/throwing_async_method_preserves_pending_await.js"),
            "A|",
            "A|SC",
        ),
    ] {
        disposal_order(
            &format!(
                include_str!("async_cases/throwing_async_method_preserves_pending_await.js.in"),
                empty = empty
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
        (
            include_str!("async_cases/suspension_sites.js"),
            Goal::Script,
            0,
        ),
        (
            include_str!("async_cases/suspension_sites_2.js"),
            Goal::Module,
            2,
        ),
        (
            include_str!("async_cases/suspension_sites_3.js"),
            Goal::Script,
            1,
        ),
        (
            include_str!("async_cases/suspension_sites_4.js"),
            Goal::Script,
            1,
        ),
        (
            include_str!("async_cases/suspension_sites_5.js"),
            Goal::Module,
            1,
        ),
        (
            include_str!("async_cases/suspension_sites_6.js"),
            Goal::Module,
            1,
        ),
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
