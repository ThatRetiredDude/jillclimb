//! Structural properties of programs compiled through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Budget, CompileError, CompileOptions, Fault, Goal, Limit, Policy, Program, Realm, Resource,
    SourceSite, Value, compile, compile_with_sites, parse,
};
use jillclimb_bytecode::{
    Condition, Constant, ConstantId, Declaration, FunctionId, FunctionKind, Instruction, Register,
    Target,
};
use jillclimb_host::{Local, run};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("failed to compile {source:?} with {error}"))
}

/// Static phase requests require linker support and cannot become ordinary imports.
#[test]
fn static_import_phases_require_linker_support() {
    for source in [
        include_str!("program_cases/static_import_phases_require_linker_support.raw.js"),
        include_str!("program_cases/static_import_phases_require_linker_support_2.raw.js"),
    ] {
        let options = CompileOptions {
            goal: Goal::Module,
            ..CompileOptions::default()
        };
        assert!(
            matches!(
                run(compile(&Local, source, options, &Policy::default())),
                Err(CompileError::Fault(Fault::Unsupported))
            ),
            "{source}"
        );
    }
}

/// Pattern declarations exclude computed keys and bind nested names
/// in order. Defaults and property reads stay in the executable body.
#[test]
fn object_binding_prologue() {
    let source = include_str!("program_cases/object_binding_prologue.js");
    let program = program(source);
    let mut events = Vec::new();
    for index in 0..program.layout().instructions {
        match program.instruction(Target(index)).unwrap() {
            Instruction::Declare {
                name,
                kind: Declaration::Const,
            } => {
                let Some(Constant::String(text)) = program.constant(name) else {
                    panic!("name")
                };
                if program.text(text).unwrap().eq("y".encode_utf16()) {
                    events.push("y");
                } else if program.text(text).unwrap().eq("z".encode_utf16()) {
                    events.push("z");
                } else {
                    assert!(program.text(text).unwrap().eq("tail".encode_utf16()));
                    events.push("tail");
                }
            }
            Instruction::Initialize { .. } => events.push("initialize"),
            Instruction::GetProperty { .. } => events.push("get"),
            Instruction::ToPropertyKey { .. } => events.push("convert"),
            Instruction::CopyDataProperties { dst, src, count } => {
                assert_eq!(count, 2);
                assert!(dst.0 > src.0 + count);
                events.push("copy");
            }
            _ => {}
        }
    }
    assert_eq!(
        events,
        [
            "y",
            "z",
            "tail",
            "get",
            "initialize",
            "convert",
            "get",
            "get",
            "initialize",
            "copy",
            "initialize"
        ]
    );
}

/// Elisions never read a value. Elements and rest use the same cached
/// next method, with separate protected regions for binding and cleanup.
#[test]
fn array_binding_protocol() {
    let source = include_str!("program_cases/array_binding_protocol.js");
    let program = program(source);
    let mut properties = Vec::new();
    let mut handlers = Vec::new();
    for index in 0..program.layout().instructions {
        match program.instruction(Target(index)).unwrap() {
            Instruction::LoadConstant { constant, .. } => {
                if let Some(Constant::String(text)) = program.constant(constant) {
                    let units = program.text(text).unwrap().collect::<Vec<_>>();
                    properties.push(String::from_utf16(&units).unwrap());
                }
            }
            Instruction::Handler { target, .. } => handlers.push((index, target.0)),
            _ => {}
        }
    }
    assert_eq!(
        properties,
        [
            "next", "done", "done", "value", "done", "value", "return", "return"
        ]
    );
    let [(start, end), (cleanup, rethrow)] = handlers.as_slice() else {
        panic!("expected two handlers")
    };
    assert!(start < end && end < cleanup && cleanup < rethrow);
}

/// Raw numeric spellings determine the radix, including Annex B octal integers.
#[test]
fn numeric_spellings() {
    for (source, expected) in [
        (include_str!("program_cases/numeric_spellings.raw.js"), 83.0),
        (
            include_str!("program_cases/numeric_spellings_2.raw.js"),
            128.0,
        ),
        (
            include_str!("program_cases/numeric_spellings_3.raw.js"),
            11.0,
        ),
        (
            include_str!("program_cases/numeric_spellings_4.raw.js"),
            255.0,
        ),
        (
            include_str!("program_cases/numeric_spellings_5.raw.js"),
            2.0,
        ),
        (
            include_str!("program_cases/numeric_spellings_6.raw.js"),
            3.0,
        ),
        (
            include_str!("program_cases/numeric_spellings_7.raw.js"),
            9_007_199_254_740_992.0,
        ),
    ] {
        let program = program(source);
        assert_eq!(
            program.constant(ConstantId(0)),
            Some(Constant::Number(expected))
        );
    }
}

/// Both arms and a nested fallback must converge at the instruction following
/// the conditional, leaving the selected value in the destination register.
#[test]
fn conditional_and_nullish() {
    let source = include_str!("program_cases/conditional_and_nullish.js");
    let program = program(source);
    let test = Register(0);
    assert_eq!(
        program.instruction(Target(1)),
        Some(Instruction::Branch {
            test,
            when: Condition::Falsy,
            target: Target(4)
        })
    );
    assert_eq!(
        program.instruction(Target(3)),
        Some(Instruction::Jump { target: Target(7) })
    );
    assert_eq!(
        program.instruction(Target(5)),
        Some(Instruction::Branch {
            test,
            when: Condition::NotNullish,
            target: Target(7)
        })
    );
    assert_eq!(
        program.instruction(Target(7)),
        Some(Instruction::Return { src: test })
    );
}

/// A case miss reaches the earlier default. An unlabeled break targets the
/// switch, while either enclosing label can continue the do-while at its test.
#[test]
fn nested_statement_jumps() {
    let source = include_str!("program_cases/nested_statement_jumps.raw.js");
    let program = program(source);
    for (at, target) in [(5, 9), (13, 16), (14, 12), (15, 19), (19, 7), (20, 7)] {
        assert_eq!(
            program.instruction(Target(at)),
            Some(Instruction::Jump {
                target: Target(target)
            })
        );
    }
    assert_eq!(
        program.instruction(Target(18)),
        Some(Instruction::Branch {
            test: Register(2),
            when: Condition::Falsy,
            target: Target(14)
        })
    );
}

/// Block lexicals enter an inner scope, while var bindings are created at
/// script entry. Literal constants preserve isolated UTF-16 surrogates.
#[test]
fn block_bindings() {
    let source = include_str!("program_cases/block_bindings.raw.js");
    let program = program(source);
    let text = |name| {
        let Some(Constant::String(text)) = program.constant(name) else {
            panic!("expected text")
        };
        program.text(text).unwrap().collect::<Vec<_>>()
    };
    let code = |at| program.instruction(Target(at)).unwrap();
    let Instruction::Declare {
        name,
        kind: Declaration::Var,
    } = code(0)
    else {
        panic!("var")
    };
    assert_eq!(text(name), [98]);
    assert_eq!(code(1), Instruction::EnterScope);
    let Instruction::Declare {
        name,
        kind: Declaration::Let,
    } = code(2)
    else {
        panic!("let")
    };
    assert_eq!(text(name), [97]);
    let Instruction::LoadConstant { dst, constant } = code(3) else {
        panic!("load")
    };
    assert_eq!(text(constant), [0xd800]);
    assert_eq!(dst, Register(1));
    assert!(matches!(
        code(4),
        Instruction::Initialize {
            src: Register(1),
            ..
        }
    ));
    assert!(matches!(
        code(5),
        Instruction::TypeofName {
            dst: Register(0),
            ..
        }
    ));
    assert_eq!(code(6), Instruction::LeaveScope);
}

/// A labeled continue leaves the switch but keeps the loop's lexical
/// environment. A labeled break leaves both. The discriminant is outside
/// the switch scope, and each for-let iteration starts with fresh bindings.
#[test]
fn scope_unwinding() {
    let source = include_str!("program_cases/scope_unwinding.js");
    let program = program(source);
    let code = |index| program.instruction(Target(index)).unwrap();
    let mut clones = Vec::new();
    let mut scoped_case = false;
    let mut outer_break = false;
    let mut outer_continue = false;
    for at in 2..program.layout().instructions {
        let before = code(at - 1);
        let earlier = code(at - 2);
        let op = code(at);
        if op == Instruction::CloneScope {
            clones.push(at);
        }
        if matches!(
            op,
            Instruction::Declare {
                kind: Declaration::Const,
                ..
            }
        ) {
            scoped_case = before == Instruction::EnterScope
                && matches!(earlier, Instruction::LoadName { .. });
        }
        if let Instruction::Jump { target } = op
            && before == Instruction::LeaveScope
        {
            if earlier == Instruction::LeaveScope {
                outer_break = true;
                assert_eq!(target, Target(1));
            } else if code(target.0) == Instruction::CloneScope {
                outer_continue = true;
            }
        }
    }
    assert_eq!(clones.len(), 2);
    assert!(matches!(
        code(clones[0] - 1),
        Instruction::Initialize { .. }
    ));
    assert!(scoped_case && outer_break && outer_continue);
}

/// Catch is protected by the outer finally handler. Both exits share a
/// single finalizer, preserving the statement completion in a lower register.
#[test]
fn try_with_two_exits() {
    let source = include_str!("program_cases/try_with_two_exits.js");
    let program = program(source);
    let mut handlers = Vec::new();
    let mut finalizers = Vec::new();
    for index in 0..program.layout().instructions {
        let instruction = program.instruction(Target(index)).unwrap();
        if let Instruction::Handler { target, .. } = instruction {
            handlers.push(target);
        }
        if let Instruction::LoadConstant { dst, constant } = instruction
            && program.constant(constant) == Some(Constant::Number(2.0))
        {
            finalizers.push(dst);
        }
    }
    let [outer, inner] = handlers.as_slice() else {
        panic!("expected two handlers")
    };
    assert!(inner.0 < outer.0);
    assert_eq!(
        program.instruction(*inner),
        Some(Instruction::EnterCatchScope)
    );
    assert_eq!(finalizers, [Register(2)]);
}

/// Key coercion precedes the value, and a final elision extends the
/// length of the array without defining a property for the absent index.
#[test]
fn literal_property_order() {
    let source = include_str!("program_cases/literal_property_order.js");
    let program = program(source);
    let code = |at| program.instruction(Target(at)).unwrap();
    let loaded = |at| {
        let Instruction::LoadConstant { constant, .. } = code(at) else {
            panic!("expected constant")
        };
        program.constant(constant).unwrap()
    };
    assert_eq!(loaded(1), Constant::Number(1.0));
    assert!(matches!(
        code(3),
        Instruction::LoadName {
            dst: Register(3),
            ..
        }
    ));
    assert!(matches!(
        code(4),
        Instruction::ToPropertyKey {
            dst: Register(3),
            src: Register(3)
        }
    ));
    assert!(matches!(
        code(5),
        Instruction::LoadName {
            dst: Register(4),
            ..
        }
    ));
    assert!(matches!(
        code(6),
        Instruction::DefineProperty {
            object: Register(2),
            key: Register(3),
            value: Register(4)
        }
    ));
    assert!(matches!(
        code(8),
        Instruction::SetPrototype {
            object: Register(2),
            ..
        }
    ));
    assert!(matches!(
        code(10),
        Instruction::CopyDataProperties {
            dst: Register(2),
            count: 0,
            ..
        }
    ));
    assert!(matches!(
        code(11),
        Instruction::DefineProperty {
            object: Register(0),
            key: Register(1),
            value: Register(2)
        }
    ));
    let Constant::String(text) = loaded(12) else {
        panic!("expected key")
    };
    assert!(program.text(text).unwrap().eq("length".encode_utf16()));
    assert_eq!(loaded(13), Constant::Number(3.0));
    assert!(matches!(
        code(14),
        Instruction::SetProperty { strict: true, .. }
    ));
}

/// A logical property assignment must retain the converted key and skip
/// both the right-hand side and store when short-circuiting.
#[test]
fn reference_assignment() {
    let source = include_str!("program_cases/reference_assignment.js");
    let program = program(source);
    let code = |at| program.instruction(Target(at)).unwrap();
    let object = Register(0);
    let key = Register(1);
    let value = Register(2);
    assert_eq!(
        code(2),
        Instruction::Branch {
            when: Condition::Nullish,
            test: object,
            target: Target(4)
        }
    );
    assert_eq!(code(3), Instruction::ToPropertyKey { dst: key, src: key });
    assert_eq!(
        code(4),
        Instruction::GetProperty {
            dst: value,
            object,
            key
        }
    );
    assert_eq!(
        code(5),
        Instruction::Branch {
            when: Condition::NotNullish,
            test: value,
            target: Target(12)
        }
    );
    let Instruction::ResolveName { dst: reference, .. } = code(6) else {
        panic!("expected resolution before the postfix update");
    };
    assert_eq!(
        code(7),
        Instruction::GetResolved {
            dst: value,
            strict: false,
            reference
        }
    );
    assert!(matches!(
        code(10),
        Instruction::PutResolved {
            reference: saved,
            value: Register(3),
            ..
        } if saved == reference
    ));
    assert_eq!(
        code(11),
        Instruction::SetProperty {
            object,
            key,
            value,
            strict: false
        }
    );
    assert_eq!(
        code(12),
        Instruction::Move {
            dst: object,
            src: value
        }
    );
}

/// Hoisted declarations and nested defaults use disjoint function regions.
/// The body gets a fresh copy of overlapping parameters with initializers.
#[test]
fn deferred_functions() {
    let source = include_str!("program_cases/deferred_functions.raw.js");
    let program = program(source);
    assert_eq!(program.sections().functions, 2);
    let outer = program.function(FunctionId(0)).unwrap();
    let inner = program.function(FunctionId(1)).unwrap();
    assert_eq!(outer.kind, FunctionKind::Normal);
    assert_eq!(outer.length, 0);
    assert_eq!(outer.registers, 2);
    assert_eq!(inner.kind, FunctionKind::Arrow);
    assert_eq!(inner.registers, 1);
    assert_eq!(
        program.source().unwrap().get(
            usize::try_from(inner.source_start).unwrap()
                ..usize::try_from(inner.source_end).unwrap()
        ),
        Some("() => x")
    );
    assert!(matches!(
        program.instruction(Target(1)),
        Some(Instruction::Closure {
            function: FunctionId(0),
            ..
        })
    ));
    assert!((outer.entry.0..inner.entry.0).any(|pc| matches!(
        program.instruction(Target(pc)),
        Some(Instruction::Declare {
            kind: Declaration::BodyVarCopy,
            ..
        })
    )));
    assert!(matches!(
        program.instruction(inner.entry),
        Some(Instruction::LoadName { .. })
    ));
}

/// Only the last definition of each global function creates a property.
/// Its order among the other functions is observable through global own keys.
#[test]
fn global_function_order() {
    for source in [
        include_str!("program_cases/global_function_order.raw.js"),
        include_str!("program_cases/global_function_order_2.raw.js"),
    ] {
        let program = program(source);
        assert_eq!(program.source(), Some(source));
        assert_eq!(program.sections().functions, 2);
        let mut names = Vec::new();
        for pc in 0..program.layout().instructions {
            let Some(Instruction::Declare { name, kind }) = program.instruction(Target(pc)) else {
                break;
            };
            let Some(Constant::String(text)) = program.constant(name) else {
                panic!("expected a binding name");
            };
            let name =
                String::from_utf16(&program.text(text).unwrap().collect::<Vec<_>>()).unwrap();
            names.push((name, kind));
        }
        assert_eq!(
            names,
            [
                ("b".to_owned(), Declaration::GlobalFunction),
                ("a".to_owned(), Declaration::GlobalFunction),
                ("unused".to_owned(), Declaration::Var),
                ("a".to_owned(), Declaration::Var),
            ]
        );
        let last = program.function(FunctionId(1)).unwrap();
        let start = usize::try_from(last.source_start).unwrap();
        let end = usize::try_from(last.source_end).unwrap();
        assert_eq!(&source[start..end], "function a(){}");
    }
}

/// A variable initializer, nested assignments and a postfix update
/// save distinct bindings. A later independent write reuses the first slot.
#[test]
fn nested_name_references() {
    let program = program(include_str!("program_cases/nested_name_references.js"));
    let mut events = Vec::new();
    for pc in 0..program.layout().instructions {
        match program.instruction(Target(pc)).unwrap() {
            Instruction::ResolveName { dst, .. } => events.push(("resolve", dst.0)),
            Instruction::GetResolved { reference, .. } => events.push(("read", reference.0)),
            Instruction::PutResolved {
                reference, strict, ..
            } => {
                assert!(strict);
                events.push(("write", reference.0));
            }
            _ => {}
        }
    }
    assert_eq!(
        events,
        [
            ("resolve", 0),
            ("resolve", 2),
            ("read", 2),
            ("resolve", 4),
            ("resolve", 6),
            ("read", 6),
            ("write", 6),
            ("write", 4),
            ("write", 2),
            ("write", 0),
            ("resolve", 0),
            ("write", 0),
        ]
    );
}

/// A destructuring assignment resolves its target before invoking the
/// property getter or the default initializer.
#[test]
fn pattern_name_reference() {
    let program = program(include_str!("program_cases/pattern_name_reference.js"));
    let mut events = Vec::new();
    for pc in 0..program.layout().instructions {
        match program.instruction(Target(pc)).unwrap() {
            Instruction::ResolveName { dst, .. } => events.push(("resolve", dst.0)),
            Instruction::GetProperty { .. } => events.push(("get", 0)),
            Instruction::PutResolved {
                reference, strict, ..
            } => {
                assert!(!strict);
                events.push(("write", reference.0));
            }
            _ => {}
        }
    }
    assert_eq!(
        events,
        [
            ("resolve", 0),
            ("get", 0),
            ("resolve", 2),
            ("write", 2),
            ("write", 0),
        ]
    );
}

/// All private operations carry a decoded name, including destructuring
/// targets. Optional calls save their receiver before reading the field.
#[test]
fn private_references() {
    let program = program(include_str!("program_cases/private_references.raw.js"));
    let mut events = Vec::new();
    let mut receiver = None;
    for pc in 0..program.layout().instructions {
        let (name, event) = match program.instruction(Target(pc)).unwrap() {
            Instruction::HasPrivate { name, .. } => (name, "has"),
            Instruction::SetPrivate { name, .. } => (name, "set"),
            Instruction::GetPrivate { dst, object, name } => {
                if object == dst {
                    let saved = Instruction::Move {
                        dst: Register(dst.0 + 1),
                        src: object,
                    };
                    assert_eq!(program.instruction(Target(pc - 1)), Some(saved));
                    receiver = Some(dst);
                }
                (name, "get")
            }
            Instruction::Call { callee, .. } if receiver == Some(callee) => {
                events.push("call");
                receiver = None;
                continue;
            }
            _ => continue,
        };
        let Some(Constant::String(text)) = program.constant(name) else {
            panic!("expected a private name");
        };
        assert!(program.text(text).unwrap().eq("#x".encode_utf16()));
        events.push(event);
    }
    assert_eq!(
        events,
        [
            "has", "set", "get", "set", "get", "set", "get", "set", "get", "set", "set", "set",
            "set", "set", "get", "call"
        ]
    );
}

/// Wrong node kinds in a copied syntax tree fail before code publication.
/// Retrying the original tree produces the same cache as fresh compilation.
#[test]
fn mismatched_syntax_roles() {
    use std::pin::pin;

    use Goal::{Module, Script};
    use jillclimb::{CacheReader, Kind, Node, export_cache};
    use jillclimb_lower::lower;

    for policy in &[Policy::default(), Policy::permissive()] {
        for &(goal, source, original, changed) in &[
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles.raw.js"),
                Kind::Unary,
                Kind::PrefixUpdate,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_2.raw.js"),
                Kind::Member,
                Kind::Call,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_3.raw.js"),
                Kind::Identifier,
                Kind::Super,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_4.raw.js"),
                Kind::PropertyName,
                Kind::PrivateIdentifier,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_5.raw.js"),
                Kind::Null,
                Kind::Boolean,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_6.raw.js"),
                Kind::Property,
                Kind::Hole,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_7.raw.js"),
                Kind::Template,
                Kind::String,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_7.raw.js"),
                Kind::TemplatePart,
                Kind::String,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_8.raw.js"),
                Kind::ClassBody,
                Kind::Block,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_9.raw.js"),
                Kind::Method,
                Kind::Property,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_10.raw.js"),
                Kind::BindingIdentifier,
                Kind::Identifier,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_11.raw.js"),
                Kind::Case,
                Kind::Block,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_12.raw.js"),
                Kind::Const,
                Kind::Using,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_13.raw.js"),
                Kind::Binding,
                Kind::Property,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_14.raw.js"),
                Kind::Let,
                Kind::Using,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_15.raw.js"),
                Kind::ForIn,
                Kind::ForOf,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_16.raw.js"),
                Kind::Shorthand,
                Kind::Rest,
            ),
            (
                Script,
                include_str!("program_cases/mismatched_syntax_roles_16.raw.js"),
                Kind::Shorthand,
                Kind::Hole,
            ),
            (
                Module,
                include_str!("program_cases/mismatched_syntax_roles_4.raw.js"),
                Kind::Member,
                Kind::Identifier,
            ),
            (
                Module,
                include_str!("program_cases/mismatched_syntax_roles_17.raw.js"),
                Kind::String,
                Kind::PropertyName,
            ),
            (
                Module,
                include_str!("program_cases/mismatched_syntax_roles_18.raw.js"),
                Kind::NamedImport,
                Kind::Property,
            ),
        ] {
            let options = CompileOptions {
                goal,
                ..CompileOptions::default()
            };
            let tree = run(pin!(parse(&Local, source, options, policy))).unwrap();
            let nodes = tree.nodes().unwrap();
            let mut altered = nodes.to_vec();
            let Some(node) = altered.iter_mut().find(|node| node.kind == original) else {
                panic!("missing {original:?} in {source}")
            };
            node.kind = changed;
            let mut budget = Budget::new(policy);
            let lower_nodes = |budget: &mut Budget, nodes: &[Node]| {
                run(pin!(lower(&Local, budget, source, options.into(), nodes)))
            };
            let error = lower_nodes(&mut budget, &altered).err();
            assert_eq!(error, Some(Fault::InvalidState), "{changed:?} in {source}");
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            let spent = budget.used(Resource::CompileWork);
            assert!(spent > 0);

            let retry = lower_nodes(&mut budget, nodes)
                .unwrap()
                .into_top_level()
                .unwrap();
            let fresh = run(pin!(compile(&Local, source, options, policy))).unwrap();
            assert_eq!(budget.used(Resource::MemoryBytes), retry.byte_len());
            assert!(budget.used(Resource::CompileWork) > spent);
            let mut actual = export_cache(&retry);
            let mut expected = export_cache(&fresh);
            while let Some(record) = expected.next_record().unwrap() {
                assert_eq!(actual.next_record().unwrap(), Some(record));
            }
            assert_eq!(actual.next_record().unwrap(), None);
        }
    }
}

/// A deferred function, branch patches and `BigInt` writes must charge the
/// same work through direct lowering and public compilation. One unit
/// short cannot publish code. Full funding preserves both `finally` effects.
#[test]
fn checked_emission_keeps_the_full_work_boundary() {
    let source = include_str!("program_cases/checked_emission_keeps_the_full_work_boundary.js");
    let options = CompileOptions::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let tree = run(parse(&Local, source, options, &policy)).unwrap();
        let mut budget = Budget::new(&policy);
        let expected = run(jillclimb_lower::lower(
            &Local,
            &mut budget,
            source,
            options.into(),
            tree.nodes().unwrap(),
        ))
        .unwrap();
        let work = budget.used(Resource::CompileWork);
        policy.set(Resource::CompileWork, Limit::Finite(work - 1));
        assert!(matches!(
            run(compile(&Local, source, options, &policy)),
            Err(CompileError::Fault(Fault::Exhausted(Resource::CompileWork)))
        ));
        policy.set(Resource::CompileWork, Limit::Finite(work));
        let actual = run(compile(&Local, source, options, &policy)).unwrap();
        let expected = expected.borrowed().unwrap();
        let actual = actual.borrowed().unwrap();
        assert!(expected.identical(&Local, &mut budget, &actual).unwrap());
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&actual)).unwrap(), Value::Boolean(true));
    }
}

/// For `new f()`, counting the site costs one unit. Recording its location
/// also pays for the scan from the end of the callee to the end of the call.
#[test]
fn mapped_emission_charges_only_for_work_performed() {
    let source = include_str!("program_cases/mismatched_syntax_roles_3.raw.js");
    let options = CompileOptions::default();
    let mut policy = Policy::default();
    let mut budget = Budget::new(&policy);
    {
        let mut parsed = run(jillclimb_parsed::parse(
            &Local,
            &mut budget,
            source,
            options,
        ))
        .unwrap();
        run(parsed.input().unwrap().lower()).unwrap();
    }
    let count_only = budget.used(Resource::CompileWork) + 1;
    let mut slots = [SourceSite::default()];
    for (capacity, work) in [(0, count_only), (1, count_only + "()".len())] {
        let sites = &mut slots[..capacity];
        policy.set(Resource::CompileWork, Limit::Finite(work - 1));
        assert!(matches!(
            run(compile_with_sites(&Local, source, options, &policy, sites)),
            Err(CompileError::Fault(Fault::Exhausted(Resource::CompileWork)))
        ));
        policy.set(Resource::CompileWork, Limit::Finite(work));
        let mapped = run(compile_with_sites(&Local, source, options, &policy, sites)).unwrap();
        assert_eq!(mapped.sites_needed(), 1);
    }
}

/// Interleaved parses with the same source extent retain independent cache
/// identities and guest results even when lowered in reverse order.
#[test]
fn lowering_uses_the_source_and_options_of_each_parse() {
    let policy = Policy::default();
    let mut first_budget = Budget::new(&policy);
    let mut second_budget = Budget::new(&policy);
    let options = CompileOptions::default();
    let strict = CompileOptions {
        strict: true,
        ..options
    };
    let null = include_str!("program_cases/parse_null.js");
    let boolean = include_str!("program_cases/parse_true.js");
    assert_eq!(null.len(), boolean.len());
    let first = run(jillclimb_parsed::parse(
        &Local,
        &mut first_budget,
        null,
        options,
    ))
    .unwrap();
    let second = run(jillclimb_parsed::parse(
        &Local,
        &mut second_budget,
        boolean,
        strict,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    for (mut parsed, source, options, expected) in [
        (second, boolean, strict, Value::Boolean(true)),
        (first, null, options, Value::Null),
    ] {
        let program = run(parsed.input().unwrap().lower())
            .unwrap()
            .into_top_level()
            .unwrap();
        let mut cache = jillclimb::export_cache(&program);
        let restored = run(jillclimb::import_cache(
            &Local, source, options, &policy, &mut cache,
        ))
        .unwrap();
        assert_eq!(
            run(realm.execute(&restored.borrowed().unwrap())).unwrap(),
            expected
        );
    }
}
