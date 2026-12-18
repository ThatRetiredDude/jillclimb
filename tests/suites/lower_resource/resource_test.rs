#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Realm,
    Resource, Value, compile,
};
use jillclimb_host::{Local, implement_storage, run};

struct Counter {
    checks: AtomicUsize,
    stop: usize,
}

impl Host for Counter {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        let count = self.checks.fetch_add(1, Relaxed);
        count >= self.stop
    }
}

impl ExtensionHost for Counter {}

implement_storage!(Counter);

fn expect(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let value = run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    assert_eq!(value, Value::Number(expected), "{source}");
}

/// Null and undefined need no method. Other values require a callable
/// disposer, whose receiver is captured before the lexical becomes visible.
#[test]
fn acquisition() {
    expect(include_str!("resource_cases/acquisition.js"), 17.0);
    expect(include_str!("resource_cases/acquisition_2.js"), 7.0);
    for init in [
        include_str!("resource_cases/acquisition_3.raw.js"),
        include_str!("resource_cases/acquisition_4.raw.js"),
        include_str!("resource_cases/acquisition_5.raw.js"),
    ] {
        expect(
            &format!(
                include_str!("resource_cases/acquisition.js.in"),
                init = init
            ),
            2.0,
        );
    }
    expect(include_str!("resource_cases/acquisition_6.js"), 2.0);
}

/// Multiple declarations dispose in reverse order. Early exits skip
/// unreached resources, including on re-entry into the same loop body.
#[test]
fn reverse_disposal() {
    expect(include_str!("resource_cases/reverse_disposal.js"), 321.0);
    expect(include_str!("resource_cases/reverse_disposal_2.js"), 2.0);
    expect(include_str!("resource_cases/reverse_disposal_3.js"), 3.0);
}

/// Successive failing disposers wrap the pending exception, leaving
/// the original value at the innermost suppressed property.
#[test]
fn suppressed_throws() {
    expect(include_str!("resource_cases/suppressed_throws.js"), 17.0);
    expect(include_str!("resource_cases/suppressed_throws_2.js"), 3.0);
}

/// Disposers run before the enclosing finally and preserve a return
/// unless disposal itself throws. The invoked method sees its receiver.
#[test]
fn return_through_disposal() {
    expect(
        include_str!("resource_cases/return_through_disposal.js"),
        19.0,
    );
    expect(
        include_str!("resource_cases/return_through_disposal_2.js"),
        19.0,
    );
}

/// A hoisted function captures the inner binding, and a switch clause
/// can run cleanup inside a nested block on the way to a break.
#[test]
fn declaration_scopes() {
    expect(include_str!("resource_cases/declaration_scopes.js"), 5.0);
    expect(include_str!("resource_cases/declaration_scopes_2.js"), 7.0);
    assert!(matches!(
        run(compile(
            &Local,
            include_str!("resource_cases/declaration_scopes_3.raw.js"),
            CompileOptions::default(),
            &Policy::default()
        )),
        Err(CompileError::Syntax { .. })
    ));
}

/// Returning during an initializer disposes only the records already
/// captured. Another yield in finally preserves the original return.
#[test]
fn suspend_during_initialization() {
    expect(
        include_str!("resource_cases/suspend_during_initialization.js"),
        123.0,
    );
}

/// An injected throw closes a default initializer's iterator before
/// disposing the surrounding resource. Both throw identities survive.
#[test]
fn throw_through_pattern_and_resource() {
    expect(
        include_str!("resource_cases/throw_through_pattern_and_resource.js"),
        12.0,
    );
}

/// Lexical nesting uses the checked guest stacks, including on exits
/// with a pending throw and a failing outermost disposer.
#[test]
fn small_native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!(
                include_str!("resource_cases/small_native_stack.js.in"),
                include_str!("resource_cases/small_native_stack.raw.js").repeat(128),
                "}".repeat(128),
            );
            expect(&source, 15.0);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A terminal host or policy fault during disposal bypasses guest catch
/// and finally. Disabling quotas retains the cancellation boundary.
#[test]
fn terminal_during_disposal() {
    let source = include_str!("resource_cases/terminal_during_disposal.raw.js");
    let mut policy = Policy::permissive();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let counter = Counter {
        checks: AtomicUsize::new(0),
        stop: usize::MAX,
    };
    let short = run(compile(
        &Local,
        &source.replace("n<100", "n>100"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let result = run(Realm::new(&counter, &policy).execute(&short)).unwrap();
    assert_eq!(result, Value::Number(1.0));
    let start = counter.checks.swap(0, Relaxed);
    let result = run(Realm::new(&counter, &policy).execute(&program)).unwrap();
    assert_eq!(result, Value::Number(101.0));
    let end = counter.checks.load(Relaxed);
    assert!(start < end);
    let counter = Counter {
        checks: AtomicUsize::new(0),
        stop: start.midpoint(end),
    };
    assert!(matches!(
        run(Realm::new(&counter, &policy).execute(&program)),
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
    policy.set(Resource::Frames, Limit::Finite(1));
    assert!(matches!(
        run(Realm::new(&Local, &policy).execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}
