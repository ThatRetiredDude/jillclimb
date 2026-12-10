//! Structural properties of programs compiled through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{
    Condition, Constant, ConstantId, Declaration, FunctionId, FunctionKind, Instruction, Register,
    Target,
};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Budget, CompileError, CompileOptions, Fault, Goal, Limit, Policy, Program, Realm, Resource,
    Value, compile, parse,
};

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
    for source in ["import source x from 'm'", "import defer * as x from 'm'"] {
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
    let source = "const {x: y=1, [key]: {z}, ...tail} = input";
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
    let source = "let [, x=1, ...tail] = input";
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
        ("0123", 83.0),
        ("0128", 128.0),
        ("0o1_3", 11.0),
        ("0Xf_F", 255.0),
        ("0b10", 2.0),
        (".3e1", 3.0),
        ("9007199254740993", 9_007_199_254_740_992.0),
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
    let source = "1 ? 2 : 3 ?? 4";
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
    let source = r"a:b:do switch (0) {default: break; case 1: continue \u0061;} while(false);";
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
    let source = r"{ let \u0061 = '\uD800'; var b; typeof (missing); }";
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
    let source =
        "outer:for(let i=1;i;){switch(i){case 0:continue outer;default:const i=2;break outer;}}";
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
    let source =
        "do try { throw 1 } catch (e) { if (e) break; continue } finally { 2 } while(false)";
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
    let source = "[,{[x]: y, __proto__: null, ...z},,]";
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
    let source = "o[k] ??= n++";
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
    let source = "function make(x = 4) {var x; return () => x}";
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
        r"'use strict'; var unused; function* \u0061(){yield 1} function b(){} function a(){} var a;",
        r"var unused; x:y:function \u0061(){} function b(){} z:function a(){} var a;",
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
    let program = program("'use strict'; var x = a ||= b = a++; z = 1");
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
    let program = program("({x: target = (other = 7)} = obj)");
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
    let program = program(
        r"class C {
             #x;
             method(o, a, b) {
                 if (!(#\u0078 in o)) return;
                 o.#x = a;
                 o.#x += a;
                 o.#x ||= b;
                 o.#x++;
                 --o.#x;
                 ([o.#x = a] = b);
                 ({ value: o.#x } = b);
                 for (o.#x of b) {}
                 for (o.#x in b) {}
                 return o?.#\u0078?.(a);
             }
         }",
    );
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
    use jillclimb_interpreter::{CacheReader, Kind, Node, export_cache};
    use jillclimb_lower::lower;

    for policy in &[Policy::default(), Policy::permissive()] {
        for &(goal, source, original, changed) in &[
            (Script, "-x", Kind::Unary, Kind::PrefixUpdate),
            (Script, "a.b ||= x", Kind::Member, Kind::Call),
            (Script, "new f()", Kind::Identifier, Kind::Super),
            (
                Script,
                "delete a.b",
                Kind::PropertyName,
                Kind::PrivateIdentifier,
            ),
            (Script, "null", Kind::Null, Kind::Boolean),
            (Script, "({ x: 1 })", Kind::Property, Kind::Hole),
            (Script, "tag`a`", Kind::Template, Kind::String),
            (Script, "tag`a`", Kind::TemplatePart, Kind::String),
            (Script, "class C {}", Kind::ClassBody, Kind::Block),
            (Script, "class C {x(){}}", Kind::Method, Kind::Property),
            (
                Script,
                "function f() {}",
                Kind::BindingIdentifier,
                Kind::Identifier,
            ),
            (Script, "switch(x){case 1:;}", Kind::Case, Kind::Block),
            (
                Script,
                "switch(x){case 1: const q = x;}",
                Kind::Const,
                Kind::Using,
            ),
            (Script, "for (let x of a);", Kind::Binding, Kind::Property),
            (Script, "for (let [x] of a);", Kind::Let, Kind::Using),
            (Script, "for (var k=0 in a);", Kind::ForIn, Kind::ForOf),
            (Script, "({a,b} = o)", Kind::Shorthand, Kind::Rest),
            (Script, "({a,b} = o)", Kind::Shorthand, Kind::Hole),
            (Module, "delete a.b", Kind::Member, Kind::Identifier),
            (Module, "import 'm'", Kind::String, Kind::PropertyName),
            (
                Module,
                "import {f} from 'm'",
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
                run(pin!(lower(&Local, budget, source, options, nodes)))
            };
            let error = lower_nodes(&mut budget, &altered).err();
            assert_eq!(error, Some(Fault::InvalidState), "{changed:?} in {source}");
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            let spent = budget.used(Resource::CompileWork);
            assert!(spent > 0);

            let retry = lower_nodes(&mut budget, nodes).unwrap();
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
    let source = "let calls = 0;
        function pick(flag) {
            try { return flag ? 0x1_0000_0001n : 2n; }
            finally { ++calls; }
        }
        pick(true) === 4294967297n && pick(false) === 2n && calls === 2";
    let options = CompileOptions::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let tree = run(parse(&Local, source, options, &policy)).unwrap();
        let mut budget = Budget::new(&policy);
        let expected = run(jillclimb_lower::lower(
            &Local,
            &mut budget,
            source,
            options,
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
