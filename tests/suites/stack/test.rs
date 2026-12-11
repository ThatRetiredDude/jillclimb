//! Exercise the linked interpreter with a small native stack.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::pin::pin;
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

/// Class heritage reads must preserve the receiver and thrown identity. After
/// an argument-list spread, yielding must defer the remaining expressions
/// without losing the `BigInt` or re-evaluating the `for-in` cursor.
#[test]
fn arguments_survive_yield_between_heritage_and_literal_evaluation() {
    let source = r#"
        let log = '', expected, sentinel = {};
        let base = new Proxy(function () {}, {
          get(target, key, receiver) {
            if (key === "prototype") {
              if (receiver !== base) throw 1;
              log += "p";
              if (expected) throw sentinel;
              expected = target.prototype;
            }
            return Reflect.get(target, key, receiver);
          }
        });
        class Child extends base {}
        if (Object.getPrototypeOf(Child.prototype) !== expected) throw 2;
        try {
          class Other extends base {}
          throw 3;
        } catch (e) {
          if (e !== sentinel) throw e;
          log += "x";
        }
        function tag(parts) {
          log += "t";
          return parts[0];
        }
        function sum(key, left, right, text, re) {
          log += "s";
          if (arguments.length !== 5 || !re.test(key + text)) throw 4;
          return Number(left + right);
        }
        function* invoke() {
          for (let key in { a: true }) {
            log += key;
            return sum(...[key, 19n], yield 41n, tag`b`, /^ab$/);
          }
        }
        let g = invoke();
        let first = g.next();
        if (first.done || first.value !== 41n || log !== "ppxa") throw 5;
        let last = g.next(23n);
        if (!last.done || log !== "ppxats") throw 6;
        last.value
    "#;
    check_pinned(source, Value::Number(42.0));
}

/// Compact search, reindexing, append and repeated integer lookup
/// must all fit the same native poll stack, even with multi-limb values.
#[test]
fn bigint_growth() {
    check_pinned(
        "let n = 0x100000000n; for (let i = 0; i < 96; ++i) n += 1n;\
         n === 0x100000060n && n - 8n === 0x100000058n",
        Value::Boolean(true),
    );
}

fn check_pinned(source: &str, expected: Value) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        // Construct, pin and drop on this thread. The worker only polls.
        let execution = pin!(realm.execute(&program));
        let result = thread::scope(|scope| {
            thread::Builder::new()
                .stack_size(64 * 1024)
                .spawn_scoped(scope, move || run(execution))
                .unwrap()
                .join()
                .unwrap()
        });
        assert_eq!(result.unwrap(), expected);
    }
}
