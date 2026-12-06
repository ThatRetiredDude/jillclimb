//! Reference evaluation and writes through public compilation and execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("failed to compile {source:?} with {error}"));
    for _ in 0..2 {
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
