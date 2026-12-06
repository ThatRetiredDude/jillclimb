#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Condition, Declaration, Instruction, Target};
use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn instructions(source: &str) -> Vec<Instruction> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source}: {err}"));
    (0..program.layout().instructions)
        .map(|index| program.instruction(Target(index)).unwrap())
        .collect()
}

/// The temporary lexical scope precedes iterator acquisition. Step and
/// value retrieval precede the region which closes on a binding/body throw.
#[test]
fn iterator_regions() {
    let code =
        instructions("outer: for (const v of values) { if (v) continue outer; break outer; }");
    let mut handlers = Vec::new();
    let mut calls = Vec::new();
    let mut checks = Vec::new();
    let mut declarations = Vec::new();
    for (at, op) in code.iter().enumerate() {
        if let Instruction::Handler { target, scopes, .. } = op {
            assert_eq!(*scopes, 0);
            handlers.push((at, usize::try_from(target.0).unwrap()));
        }
        if matches!(op, Instruction::Call { .. }) {
            calls.push(at);
        }
        if matches!(op, Instruction::RequireObject { .. }) {
            checks.push(at);
        }
        if let Instruction::Declare { kind, .. } = op {
            declarations.push((at, *kind));
        }
    }
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0].1, Declaration::Let);
    assert_eq!(declarations[1].1, Declaration::Const);
    assert_eq!(handlers.len(), 2);
    assert_eq!(calls.len(), 4);
    assert_eq!(checks, [calls[0] + 1, calls[1] + 1, calls[3] + 1]);
    assert!(declarations[0].0 < calls[0] && calls[1] < handlers[0].0);
    assert!(handlers[0].0 < declarations[1].0 && declarations[1].0 < handlers[0].1);
    assert_eq!(handlers[0].1, handlers[1].0);
    assert!(handlers[1].0 < calls[2] && calls[2] < handlers[1].1);
    assert!(matches!(code[handlers[1].1], Instruction::Throw { .. }));
    assert!(handlers[1].1 < calls[3]);
    assert!(code.iter().any(|op| matches!(
        op,
        Instruction::Branch {
            when: Condition::NotNullish,
            ..
        }
    )));
}

/// The sloppy Annex B initializer runs before enumerating. For-in has
/// no iterator return method and skips nullish sources without touching LHS.
#[test]
fn enumeration() {
    let code = instructions("for (var k=1 in obj) break;");
    let at = |predicate: fn(&Instruction) -> bool| code.iter().position(predicate).unwrap();
    assert!(
        at(|op| matches!(op, Instruction::StoreName { .. }))
            < at(|op| matches!(op, Instruction::LoadName { .. }))
    );
    assert!(
        at(|op| matches!(op, Instruction::ForInStart { .. }))
            < at(|op| matches!(op, Instruction::ForInNext { .. }))
    );
    assert!(
        !code
            .iter()
            .any(|op| matches!(op, Instruction::Call { .. } | Instruction::Handler { .. }))
    );
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        "1;for (x in null) throw 1;",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
        Value::Undefined
    );
}

/// The assignment target of a for-of loop is evaluated and written inside
/// the region protected by iterator cleanup.
#[test]
fn repeated_property_reference() {
    let code = instructions("for (target[key] of source) break;");
    let start = code
        .iter()
        .position(|op| matches!(op, Instruction::Handler { .. }))
        .unwrap();
    let Instruction::Handler { target, .. } = code[start] else {
        panic!("handler")
    };
    let body = &code[start..usize::try_from(target.0).unwrap()];
    assert!(
        body.iter()
            .any(|op| matches!(op, Instruction::SetProperty { .. }))
    );
}

/// Exit paths share a close sequence, even across try/finally, an inner
/// enumeration, and returns from a separately compiled function.
#[test]
fn nested_transfers() {
    let code = instructions(
        "function f(xs) {
             a: for (const x of xs) {
                 try {
                     for (let y in x) {
                         if (y) continue a;
                         if (x) break a;
                         return y;
                     }
                     return x;
                 } finally { if (!x) break a; }
             }
             return 0;
         }",
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Call { .. }))
            .count(),
        4
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Handler { .. }))
            .count(),
        3
    );
}
