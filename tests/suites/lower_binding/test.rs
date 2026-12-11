//! Declaration instantiation through the embedding API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{Declaration, Instruction, Register, Target};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Program, Realm, Value, compile,
};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("compiling {source:?} failed with {error}"))
}

fn instructions(source: &str) -> Vec<Instruction> {
    let program = program(source);
    (0..program.layout().instructions)
        .map(|index| program.instruction(Target(index)).unwrap())
        .collect()
}

/// Every selector can observe all clause functions. Neither the discriminant
/// nor the completion register can double as a closure temporary.
#[test]
fn functions_across_clauses() {
    let code = instructions(
        "'use strict'; switch (x) {case f(): case 7: function g(){} default: function f(){}}",
    );
    let start = code
        .iter()
        .position(|i| *i == Instruction::EnterScope)
        .unwrap();
    assert!(matches!(
        code[start - 1],
        Instruction::LoadName {
            dst: Register(1),
            ..
        }
    ));
    assert!(matches!(
        code[start + 1..start + 7],
        [
            Instruction::Declare {
                kind: Declaration::Let,
                ..
            },
            Instruction::Declare {
                kind: Declaration::Let,
                ..
            },
            Instruction::Closure {
                dst: Register(2),
                ..
            },
            Instruction::Initialize { .. },
            Instruction::Closure {
                dst: Register(2),
                ..
            },
            Instruction::Initialize { .. },
        ]
    ));
}

/// A repeated block function updates the shared initialized binding.
/// Labels preserve declaration scope and the order of following siblings.
#[test]
fn labelled_and_repeated_functions() {
    let code =
        instructions("a: b: function x(){} function y(){} {f(); function f(){} function f(){}}");
    assert_eq!(
        code.iter()
            .filter(|i| matches!(i, Instruction::Closure { .. }))
            .count(),
        4
    );
    let start = code
        .iter()
        .position(|i| *i == Instruction::EnterScope)
        .unwrap();
    assert!(matches!(
        code[start + 1..start + 6],
        [
            Instruction::Declare {
                kind: Declaration::Let,
                ..
            },
            Instruction::Closure { .. },
            Instruction::Initialize { .. },
            Instruction::Closure { .. },
            Instruction::StoreName { .. },
        ]
    ));
}

/// An outer lexical binding suppresses projection. Each bare if branch
/// still creates and initializes its own private lexical binding.
#[test]
fn implicit_blocks() {
    let code = instructions("let f; if (true) function f() {} else function f() {}");
    let mut blocks = 0;
    for ops in code.windows(5) {
        if matches!(
            ops,
            [
                Instruction::EnterScope,
                Instruction::Declare {
                    kind: Declaration::Let,
                    ..
                },
                Instruction::Closure { .. },
                Instruction::Initialize { .. },
                Instruction::LeaveScope,
            ]
        ) {
            blocks += 1;
        }
    }
    assert_eq!(blocks, 2);
}

/// The additional variable exists before control reaches a block, but
/// receives its current local value only when the declaration executes.
#[test]
fn legacy_assignment_order() {
    let code = instructions("if (take) { f=3; function f(){} } f");
    assert!(matches!(
        code[0],
        Instruction::Declare {
            kind: Declaration::LegacyVar,
            ..
        }
    ));
    let copy = code
        .iter()
        .position(|i| matches!(i, Instruction::StoreBlockFunction { .. }))
        .unwrap();
    let Instruction::StoreBlockFunction { name, src } = code[copy] else {
        unreachable!()
    };
    assert_eq!(
        code[copy - 1],
        Instruction::LoadName {
            dst: src,
            name,
            strict: false
        }
    );
    assert_eq!(code[copy + 1], Instruction::LeaveScope);
    assert!(code[..copy].iter().any(|i| matches!(i, Instruction::Branch {target, ..} if usize::try_from(target.0).unwrap() > copy)));
    let code = instructions("if (take) function f(){}");
    assert!(code.windows(4).any(|ops| matches!(
        ops,
        [
            Instruction::Initialize { .. },
            Instruction::LoadName { .. },
            Instruction::StoreBlockFunction { .. },
            Instruction::LeaveScope
        ]
    )));
}

/// Only an explicit parameter prevents the Annex B store. An implicit
/// arguments binding needs no new hoisted var, even with an escaped name.
#[test]
fn body_projection() {
    for (source, stores, variables) in [
        ("(function(p=0){{function p(){}}})", 0, 0),
        ("(function(p=0){{function q(){}}})", 1, 1),
        (r"(function(p=0){{function \u0061rguments(){}}})", 1, 0),
        ("(function(arguments){{function arguments(){}}})", 0, 0),
    ] {
        let code = instructions(source);
        assert_eq!(
            code.iter()
                .filter(|op| matches!(op, Instruction::StoreBlockFunction { .. }))
                .count(),
            stores
        );
        assert_eq!(
            code.iter()
                .filter(|op| matches!(
                    op,
                    Instruction::Declare {
                        kind: Declaration::BodyVarCopy,
                        ..
                    }
                ))
                .count(),
            variables
        );
    }
}

/// A script replaces a configurable global with a nonconfigurable function.
/// Earlier calls in the same script see the last declaration, even under a label.
#[test]
fn global_redefinition() {
    let realm = Realm::new(&Local, &Policy::default());
    let first = program("globalThis.f = 4");
    assert_eq!(run(realm.execute(&first)).unwrap(), Value::Number(4.0));
    let second = program(
        "let result = f(); function f() { return 1; }
         function g() { return 3; } label: function f() { return g(); }
         delete f ? 0 : result",
    );
    assert_eq!(run(realm.execute(&second)).unwrap(), Value::Number(3.0));
}

/// Failed global checks leave neither new lexicals nor function properties.
/// An existing lexical conflict takes precedence over a restricted property.
#[test]
fn global_declaration_rollback() {
    let realm = Realm::new(&Local, &Policy::default());
    let forbidden = program("function staged(){} let pending; function undefined(){}");
    let Err(ExecutionError::Exception(error)) = run(realm.execute(&forbidden)) else {
        panic!("expected a restricted property error");
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Type));
    let retry = program("let staged = 8, pending = 3; staged + pending");
    assert_eq!(run(realm.execute(&retry)).unwrap(), Value::Number(11.0));
    let Err(ExecutionError::Exception(error)) = run(realm.execute(&forbidden)) else {
        panic!("expected a lexical conflict");
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Syntax));
}

fn check(sources: &[&str]) {
    let policy = Policy::default();
    for source in sources {
        let program = program(source);
        let value = run(Realm::new(&Local, &policy).execute(&program))
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Local functions exist at block entry, including selectors and earlier
/// statements. Ineligible declarations leave the outer scope untouched.
#[test]
fn lexical_functions() {
    check(&[
        "'use strict'; let r; switch (4) { case f(): r=8; break; default: function f(){return 4} } r===8",
        "let r; {r=f(); function f(){return 1} function f(){return 2}} r===2 && f()===2",
        "let f=3; {function f(){} function f(){}} f===3",
        "a: b: function f(){return 3} f()===3",
        "let r; {r=f(); label: function f(){return 5}} r===5 && f()===5",
        "switch (2) {case 1: function f(){} case 2: function f(){return 4}} f()===4",
        "let f=6; if(true) function f(){} f===6",
        "function outer({f}) { {function f(){}} return f } outer({f:7})===7",
        r"function outer([\u0066]) { {function f(){}} return f } outer([7])===7",
        "function outer(f){ {function f(){}} return f } outer(7)===7",
    ]);
}

/// Inherited traps see the global receiver. Global lexical bindings shadow
/// the object record and @@unscopables applies only to with environments.
#[test]
fn inherited_global_traps() {
    check(&[r#"
        let log = "", own = 10;
        Object.setPrototypeOf(globalThis, new Proxy({}, {
            has(t, key) { return key === "viaProxy" || key === "own"; },
            get(t, key, receiver) {
                if (key !== "viaProxy" || receiver !== globalThis) throw 0;
                log += "g";
                return 5;
            },
            set(t, key, value, receiver) {
                if (receiver !== globalThis) throw 0;
                log += key + value;
                return true;
            }
        }));
        viaProxy += 2;
        missing = 3;
        own === 10 && typeof unknown === "undefined" && log === "gviaProxy7missing3"
    "#]);
}

/// Hoisting introduces an undefined var. Control flow and the current
/// value of the block binding determine what goes into that variable.
#[test]
fn legacy_functions() {
    check(&[
        "let before=f; {function f(){return 1}} before===undefined && f()===1",
        "if(false) function f(){} f===undefined",
        "if(false) function f(){} else function f(){return 2} f()===2",
        "{f=3; function f(){}} f===3",
        "{function f(){return 4} f=0} f()===4",
        "L: {break L; function f(){}} f===undefined",
        "let r; switch (5) {case f(): r=f(); break; default: function f(){return 5}} r===5 && f===undefined",
        "switch (1) {case 1: case 2: function f(){return 6}} f()===6",
        "var f=0; try {throw 7} catch (f) { {function f(){return 8}} if(f!==7)throw f } f()===8",
        "function g(){let r=9; {function f(){return r}} return f} g()()===9",
        "function g(r=10){{function f(){'use strict';return r}} return f()} g()===10",
        "var arguments=1; (()=>{let v=arguments; {function arguments(){return 2}} return v===1 && arguments()===2})() && arguments===1",
        "function g(read=()=>arguments){{function arguments(){return 3}} return arguments()===3 && read().length===0} g()",
        "function g(arguments){{function arguments(){}} return arguments} g(42)===42",
    ]);
}

/// The same immutable program can project a global in a fresh realm while
/// preserving another realm's pre-existing global lexical declaration.
#[test]
fn global_eligibility_per_realm() {
    let policy = Policy::default();
    let code = program("{function f(){return 42}} typeof f==='function' ? f() : f");
    let left = Realm::new(&Local, &policy);
    let right = Realm::new(&Local, &policy);
    run(left.execute(&program("let f=9"))).unwrap();
    assert_eq!(run(left.execute(&code)).unwrap(), Value::Number(9.0));
    assert_eq!(run(right.execute(&code)).unwrap(), Value::Number(42.0));
    assert_eq!(run(left.execute(&code)).unwrap(), Value::Number(9.0));
}

/// Optional global vars come first. A name explicitly declared anywhere
/// in the script keeps its normal position yet still receives a block value.
#[test]
fn mixed_global_property_order() {
    let source = r"
        var first;
        function ordinary(){return 0}
        {function last(){return 1}}
        if(false) function added(){}
        {function ordinary(){return 2}}
        switch(1){case 1: function more(){return 3}}
        if(false){var \u006cast}
        let keys=Object.keys(globalThis), n=keys.length;
        keys[n-5]==='added' && keys[n-4]==='more' &&
        keys[n-3]==='ordinary' && keys[n-2]==='first' && keys[n-1]==='last' &&
        last()===1 && ordinary()===2 && more()===3 && added===undefined
    ";
    check(&[source]);
}

/// Resource names are uninitialized from scope entry. Their finalizer
/// starts at the first using so earlier strict calls can release the frame.
#[test]
fn dispose_only_after_reaching_using() {
    let code =
        instructions("'use strict'; function f(n){if(n)return f(n-1); using r=null; return f(0)}");
    let declared = code
        .iter()
        .position(|i| {
            matches!(
                i,
                Instruction::Declare {
                    kind: Declaration::Const,
                    ..
                }
            )
        })
        .unwrap();
    let first = code
        .iter()
        .position(|i| matches!(i, Instruction::Call { .. }))
        .unwrap();
    let handler = code
        .iter()
        .position(|i| matches!(i, Instruction::Handler { .. }))
        .unwrap();
    assert!(declared < first && first < handler);
    let Instruction::Handler { target, .. } = code[handler] else {
        unreachable!()
    };
    let end = usize::try_from(target.0).unwrap();
    assert!(
        code[handler..end]
            .iter()
            .any(|i| matches!(i, Instruction::Call { .. }))
    );
    check(&[
        "let saved; function f(){saved=()=>r; return 1; using r=null} f();
         try{saved()}catch(e){e instanceof ReferenceError}",
        "let sum=0; for(let i=0;i<3;++i){if(i===1) continue;
         using x={ [Symbol.dispose](){sum+=i+1} }; using y=null} sum===4",
        "true; {using x=null}",
        "{false; true; using x=null; using y=null}",
    ]);
}
