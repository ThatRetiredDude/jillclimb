//! Exercise the linked interpreter with a small native stack.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileError, CompileOptions, Policy, Realm, Value, compile};

const DEPTH: usize = 8192;

/// Parsing, lowering, execution and cleanup on both success and syntax failure
/// must tolerate guest nesting much deeper than the native stack can hold.
#[test]
fn deeply_nested_expression() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                // The last digit moves an exact halfway case just above the
                // midpoint between 1 and the next binary64 value.
                let midpoint = "1.00000000000000011102230246251565404236316680908203125";
                let mut source = format!(
                    "{}{midpoint}{}1{}",
                    "(-".repeat(DEPTH),
                    "0".repeat(1024),
                    ")".repeat(DEPTH - 1),
                );
                let options = CompileOptions::default();
                assert!(matches!(
                    run(compile(&Local, &source, options, &policy)),
                    Err(CompileError::Syntax { .. })
                ));
                source.push(')');
                let program = run(compile(&Local, &source, options, &policy)).unwrap();
                drop(source);
                let realm = Realm::new(&Local, &policy);
                let value = run(realm.execute(&program)).unwrap();
                assert_eq!(value, Value::Number(1.0_f64.next_up()));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
