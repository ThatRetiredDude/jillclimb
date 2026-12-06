//! Call and optional chain lowering through the public compiler.

#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Instruction, Register, Target};
use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

/// Parentheses preserve a method reference. Calling the computed key
/// must leave both the base and the saved receiver intact.
#[test]
fn call_window() {
    let policy = Policy::default();
    let code = run(compile(
        &Local,
        "(obj[key()])(first,second)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let instructions: Vec<_> = (0..code.layout().instructions)
        .map(|i| code.instruction(Target(i)).unwrap())
        .filter(|op| {
            matches!(
                op,
                Instruction::Move { .. }
                    | Instruction::GetProperty { .. }
                    | Instruction::Call { .. }
            )
        })
        .collect();
    let callee = Register(0);
    let receiver = Register(1);
    let key = Register(2);
    assert_eq!(
        instructions,
        [
            Instruction::Move {
                dst: receiver,
                src: callee
            },
            Instruction::Call {
                dst: key,
                callee: key,
                count: 0
            },
            Instruction::GetProperty {
                dst: callee,
                object: callee,
                key
            },
            Instruction::Call {
                dst: callee,
                callee,
                count: 2
            },
        ]
    );
    let ctor = run(compile(
        &Local,
        "new C(first,second)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(ctor.layout().registers, 3);
    assert!((0..ctor.layout().instructions).any(|i| matches!(
        ctor.instruction(Target(i)),
        Some(Instruction::Construct { count: 2, .. })
    )));
}

/// A nullish guard skips the complete chain, including unbound names,
/// computed keys, calls and argument evaluation. Grouping ends the chain.
#[test]
fn optional_short_circuits() {
    let policy = Policy::default();
    for source in [
        "null?.[missing()].tail(missing())",
        "(void 0)?.(missing())",
        "(null?.value)?.(missing())",
        "null?.method?.(missing()).tail",
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let result = run(Realm::new(&Local, &policy).execute(&code)).unwrap();
        assert_eq!(result, Value::Undefined);
    }
}

/// Consecutive calls reuse the same register window and one chain exit.
#[test]
fn deep_chain() {
    let source = format!("null{}", "?.()".repeat(5000));
    let policy = Policy::default();
    let code = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(code.layout().registers, 2);
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
        Value::Undefined
    );
}

/// Delete never reads the final property. A nullish guard returns true.
#[test]
fn delete_references() {
    let policy = Policy::default();
    for source in [
        "delete (null?.[missing()])",
        "delete null?.method(missing()).x",
        "delete null?.(missing())",
        "delete (false, 1)",
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
            Value::Boolean(true)
        );
    }
    let source = "delete (name); delete (obj[prop]);";
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let mut ops = (0..code.layout().instructions).map(|i| code.instruction(Target(i)).unwrap());
    assert!(
        ops.clone()
            .any(|op| matches!(op, Instruction::DeleteName { .. }))
    );
    assert!(
        ops.clone()
            .any(|op| matches!(op, Instruction::DeleteProperty { strict: false, .. }))
    );
    assert!(!ops.any(|op| matches!(op, Instruction::GetProperty { .. })));
}

/// Each substitution converts to a string before the next call.
#[test]
fn template_order() {
    let code = run(compile(
        &Local,
        "`a${first()}b${second()}c`",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let effects = (0..code.layout().instructions).filter_map(|i| {
        match code.instruction(Target(i)).unwrap() {
            Instruction::Call { .. } => Some("call"),
            Instruction::ToString { .. } => Some("convert"),
            _ => None,
        }
    });
    assert!(effects.eq(["call", "convert", "call", "convert"]));
}

/// Method receivers, substitution conversions and delete results preserve
/// guest-visible values when the same program runs in independent realms.
#[test]
fn member_execution() {
    let policy = Policy::default();
    for src in [
        r"('A\u030A'.normalize)('NFC') === '\u00C5'",
        r"('A\u030A'?.normalize)('NFC') === '\u00C5'",
        r"'A\u030A'['normalize']?.('NFC') === '\u00C5'",
        r"`a${1+2}b${true}\u{dc00}` === 'a3btrue\udc00'",
        "delete missingName",
        "let i = 0; null?.[i++]?.(i++); i === 0",
    ] {
        let code = run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
        for _ in 0..2 {
            let got = run(Realm::new(&Local, &policy).execute(&code));
            assert!(matches!(got, Ok(Value::Boolean(true))), "{src}: {got:?}");
        }
    }
}
