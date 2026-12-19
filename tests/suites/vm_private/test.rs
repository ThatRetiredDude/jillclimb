//! Private names in compiled programs and imported bytecode.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Budget, CompileOptions, ExecutionError, Fault, Policy, Realm, Value, compile, export_cache,
    import_cache,
};
use jillclimb_bytecode::{
    Builder, Constant, ConstantId, Declaration, Function, FunctionId, FunctionKind, Instruction,
    Layout, PrivateMethodKind, Register, Sections, Text,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed to compile: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Every class evaluation gives its closures a fresh identity. Public
/// property lookup and prototype inheritance cannot reveal private slots.
#[test]
fn repeated_evaluations() {
    check(include_str!("cases/repeated_evaluations.js"));
}

/// A public property with the same spelling cannot pass a brand check.
/// Freezing the receiver keeps its private field mutable.
#[test]
fn receiver_checks() {
    check(include_str!("cases/receiver_checks.js"));
}

/// Without a private method brand the duplicate field is detected only after
/// its initializer has run. Rejection must preserve the original field value.
#[test]
fn field_stamp_evaluates_before_duplicate_check() {
    check(include_str!(
        "cases/field_stamp_evaluates_before_duplicate_check.js"
    ));
}

/// Nested classes retain other private names from the enclosing class.
/// Static and instance initialization use the same decoded spellings.
#[test]
fn nested_classes() {
    check(include_str!("cases/nested_classes.raw.js"));
}

/// Direct eval inherits private names and its returned closures retain the
/// particular class evaluation. Nested class declarations shadow by spelling.
#[test]
fn direct_eval_captures() {
    check(include_str!("cases/direct_eval_captures.js"));
}

/// Invalid private names reject the entire eval before any effects. Indirect
/// eval and dynamic functions have no access to the caller's private names.
#[test]
fn eval_private_boundary() {
    check(include_str!("cases/eval_private_boundary.js"));
}

/// Structurally valid bytecode holding an undeclared private spelling
/// cannot manufacture a private identity or treat it as a property key.
#[test]
fn undeclared_operand() {
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let (mut code, mut memory) = run(Builder::with_text(
        &Local,
        &mut budget,
        "",
        jillclimb_bytecode::CompileOptions::default(),
        Layout {
            registers: 1,
            constants: 1,
            instructions: 3,
        },
        2,
    ))
    .unwrap();
    for unit in "#x".encode_utf16() {
        code.unit(unit).unwrap();
    }
    code.constant(Constant::String(Text { start: 0, len: 2 }))
        .unwrap();
    let dst = Register(0);
    code.emit(Instruction::NewObject { dst }).unwrap();
    code.emit(Instruction::HasPrivate {
        dst,
        object: dst,
        name: ConstantId(0),
    })
    .unwrap();
    code.emit(Instruction::Return { src: dst }).unwrap();
    let program = run(code.finish(&Local, &mut memory))
        .unwrap()
        .into_top_level()
        .unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}

/// A verified cache can rearrange valid operations. Only a class in
/// the declaring scope may install a method, once, on its own private name.
#[test]
fn private_method_authority() {
    enum Expected {
        Installed,
        InvalidState,
        TypeError,
    }
    use Expected::{Installed, InvalidState, TypeError};
    use FunctionKind::{Class, Normal};

    let dst = Register(0);
    let name = ConstantId(0);
    let enter = Instruction::EnterScope;
    let leave = Instruction::LeaveScope;
    let class = Instruction::Closure {
        dst,
        function: FunctionId(0),
    };
    let member = |kind| Instruction::DefinePrivateMethod {
        class: dst,
        name,
        function: FunctionId(1),
        kind,
    };
    let define = member(PrivateMethodKind::StaticMethod);
    let instance = member(PrivateMethodKind::InstanceMethod);
    let get = member(PrivateMethodKind::StaticGetter);
    let set = member(PrivateMethodKind::StaticSetter);
    let instance_set = member(PrivateMethodKind::InstanceSetter);
    let spelling = Instruction::LoadConstant {
        dst,
        constant: name,
    };
    for (kind, sequence, expected) in [
        (Class, [enter, leave, class, define], Installed),
        (Class, [class, enter, define, leave], InvalidState),
        (Class, [enter, class, define, leave], InvalidState),
        (Class, [enter, class, leave, define], InvalidState),
        (Class, [enter, leave, spelling, define], InvalidState),
        (Normal, [enter, leave, class, define], InvalidState),
        (Class, [spelling, class, define, define], TypeError),
        (Class, [spelling, class, instance, instance], TypeError),
        (Class, [spelling, class, get, set], Installed),
        (Class, [spelling, class, get, instance_set], TypeError),
        (Class, [spelling, class, instance_set, get], TypeError),
    ] {
        let options = CompileOptions::default();
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut memory) = run(Builder::with_sections(
            &Local,
            &mut budget,
            "",
            options.into(),
            Layout {
                registers: 1,
                constants: 1,
                instructions: 11,
            },
            Sections {
                text_units: 2,
                functions: 2,
                module_entries: 0,
            },
        ))
        .unwrap();
        for unit in "#m".encode_utf16() {
            code.unit(unit).unwrap();
        }
        code.constant(Constant::String(Text { start: 0, len: 2 }))
            .unwrap();
        code.emit(enter).unwrap();
        code.emit(Instruction::Declare {
            name,
            kind: Declaration::PrivateName,
        })
        .unwrap();
        for op in sequence {
            code.emit(op).unwrap();
        }
        code.emit(Instruction::HasPrivate {
            dst,
            object: dst,
            name,
        })
        .unwrap();
        code.emit(leave).unwrap();
        code.emit(Instruction::Return { src: dst }).unwrap();
        for kind in [kind, FunctionKind::Method] {
            code.function(Function {
                kind,
                strict: true,
                entry: code.current(),
                registers: 1,
                length: 0,
                name: None,
                source_start: 0,
                source_end: 0,
            })
            .unwrap();
            code.emit(Instruction::Return { src: dst }).unwrap();
        }
        let image = run(code.finish(&Local, &mut memory))
            .unwrap()
            .into_top_level()
            .unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let imported = run(import_cache(
                &Local,
                "",
                options,
                &policy,
                &mut export_cache(&image),
            ))
            .unwrap();
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&imported));
            match expected {
                Installed => assert_eq!(result.unwrap(), Value::Boolean(true)),
                InvalidState => assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::InvalidState))
                )),
                TypeError => {
                    let Err(ExecutionError::Exception(error)) = result else {
                        panic!("duplicate private method definition: {result:?}")
                    };
                    assert_eq!(
                        realm.error_kind(error).unwrap(),
                        Some(jillclimb::ErrorKind::Type)
                    );
                }
            }
        }
    }
}
