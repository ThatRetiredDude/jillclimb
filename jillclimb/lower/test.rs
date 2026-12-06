#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::pending;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bytecode::{
    CodeHost, CompileOptions, Condition, Constant, ConstantId, Declaration, FunctionId,
    FunctionKind, Instruction, Register, Target,
};
use lower::{LowerFrame, LowerHost, lower};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use syntax::{Id, Kind, Node, Span};

#[derive(Default)]
struct Storage {
    pause: Option<Request>,
    cancelled: Cell<bool>,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        if self.pause == Some(Request::Code) {
            pending::<()>().await;
        }
        let mut code = Vec::new();
        code.try_reserve_exact(bytes)?;
        code.resize(bytes, 0);
        Ok(code)
    }
}

impl LowerHost for Storage {
    type LowerFrames = Vec<LowerFrame>;

    async fn lower_frames(&self, slots: usize) -> Result<Self::LowerFrames, Self::Error> {
        if self.pause == Some(Request::Frames) {
            pending::<()>().await;
        }
        let mut frames = Vec::new();
        frames.try_reserve_exact(slots)?;
        frames.resize(slots, LowerFrame::default());
        Ok(frames)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Request {
    Frames,
    Code,
}

fn poll<F>(future: F) -> Poll<F::Output>
where
    F: Future,
{
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

fn append(
    nodes: &mut Vec<Node>,
    source: &str,
    kind: Kind,
    token: &str,
    children: &[usize],
) -> usize {
    let start = u32::try_from(source.find(token).unwrap()).unwrap();
    let end = start + u32::try_from(token.len()).unwrap();
    let index = nodes.len();
    let mut first_child = None;
    let mut subtree_start = u32::try_from(index).unwrap();
    for &child in children.iter().rev() {
        nodes[child].parent = Id::new(index);
        nodes[child].next = first_child;
        subtree_start = nodes[child].subtree_start;
        first_child = Id::new(child);
    }
    nodes.push(Node {
        kind,
        token: Span { start, end },
        first_child,
        subtree_start,
        ..Node::default()
    });
    index
}

/// Pattern declarations exclude computed keys and bind nested names
/// in order. Defaults and property reads stay in the executable body.
#[test]
fn object_binding_prologue() {
    let source = "const {x: y=1, [key]: {z}, ...tail} = input";
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let key = add(Kind::PropertyName, "x", &[]);
    let name = add(Kind::BindingIdentifier, "y", &[]);
    let init = add(Kind::Number, "1", &[]);
    let target = add(Kind::DefaultValue, "", &[name, init]);
    let first = add(Kind::Property, "", &[key, target]);
    let expr = add(Kind::Identifier, "key", &[]);
    let key = add(Kind::ComputedName, "", &[expr]);
    let name = add(Kind::BindingIdentifier, "z", &[]);
    let short = add(Kind::Shorthand, "", &[name]);
    let nested = add(Kind::ObjectBinding, "", &[short]);
    let next = add(Kind::Property, "", &[key, nested]);
    let name = add(Kind::BindingIdentifier, "tail", &[]);
    let tail = add(Kind::Rest, "", &[name]);
    let pattern = add(Kind::ObjectBinding, "", &[first, next, tail]);
    let value = add(Kind::Identifier, "input", &[]);
    let binding = add(Kind::Binding, "", &[pattern, value]);
    let declaration = add(Kind::Const, "", &[binding]);
    add(Kind::Script, "", &[declaration]);

    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let hole = add(Kind::Hole, "", &[]);
    let name = add(Kind::BindingIdentifier, "x", &[]);
    let init = add(Kind::Number, "1", &[]);
    let target = add(Kind::DefaultValue, "", &[name, init]);
    let name = add(Kind::BindingIdentifier, "tail", &[]);
    let tail = add(Kind::Rest, "", &[name]);
    let pattern = add(Kind::ArrayBinding, "", &[hole, target, tail]);
    let value = add(Kind::Identifier, "input", &[]);
    let binding = add(Kind::Binding, "", &[pattern, value]);
    let declaration = add(Kind::Let, "", &[binding]);
    add(Kind::Script, "", &[declaration]);

    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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

/// Nested unary expressions use one register and an explicit host stack.
#[test]
fn deep_unary() {
    let depth = 20_000_u32;
    let mut source = "!".repeat(usize::try_from(depth).unwrap());
    source.push('5');
    let mut nodes = vec![Node {
        kind: Kind::Number,
        token: Span {
            start: depth,
            end: depth + 1,
        },
        ..Node::default()
    }];
    for start in (0..depth).rev() {
        nodes.push(Node {
            kind: Kind::Unary,
            token: Span {
                start,
                end: start + 1,
            },
            first_child: Id::new(nodes.len() - 1),
            ..Node::default()
        });
    }
    for kind in [Kind::ExpressionStatement, Kind::Script] {
        nodes.push(Node {
            kind,
            first_child: Id::new(nodes.len() - 1),
            ..Node::default()
        });
    }
    let last = nodes.len() - 1;
    for (index, node) in nodes.iter_mut().take(last).enumerate() {
        node.parent = Id::new(index + 1);
    }
    let mut budget = Budget::new(&Policy::permissive());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        &source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
    assert_eq!(program.layout().instructions, depth + 2);
    assert_eq!(program.layout().registers, 1);
    assert_eq!(budget.used(Resource::MemoryBytes), program.byte_len());
}

/// Both storage requests observe cancellation while the host is still pending.
/// Dropping a pending future also releases every outstanding reservation.
#[test]
fn pending_allocations() {
    let options = CompileOptions::default();
    let nodes = [Node {
        kind: Kind::Script,
        ..Node::default()
    }];
    for policy in [Policy::default(), Policy::permissive()] {
        for request in [Request::Frames, Request::Code] {
            for cancel in [false, true] {
                let host = Storage {
                    pause: Some(request),
                    ..Storage::default()
                };
                let mut budget = Budget::new(&policy);
                {
                    let mut future = pin!(lower(&host, &mut budget, "", options, &nodes));
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(future.as_mut().poll(&mut cx).is_pending());
                    if cancel {
                        host.cancelled.set(true);
                        assert!(matches!(
                            future.as_mut().poll(&mut cx),
                            Poll::Ready(Err(Fault::Cancelled))
                        ));
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                assert_eq!(budget.used(Resource::HostOperations), 0);
            }
        }
    }
}

/// A failed emission releases both allocations and keeps completed work charged.
#[test]
fn emission_exhaustion() {
    let root = Node {
        kind: Kind::Script,
        ..Node::default()
    };
    let mut policy = Policy::permissive();
    policy.set(Resource::CompileWork, Limit::Finite(1));
    let mut budget = Budget::new(&policy);
    assert!(matches!(
        poll(lower(
            &Storage::default(),
            &mut budget,
            "",
            CompileOptions::default(),
            &[root]
        )),
        Poll::Ready(Err(Fault::Exhausted(Resource::CompileWork)))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::HostOperations), 0);
    assert_eq!(budget.used(Resource::CompileWork), 1);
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
        let nodes = [
            Node {
                kind: Kind::Number,
                token: Span {
                    start: 0,
                    end: u32::try_from(source.len()).unwrap(),
                },
                parent: Id::new(1),
                ..Node::default()
            },
            Node {
                kind: Kind::ExpressionStatement,
                first_child: Id::new(0),
                parent: Id::new(2),
                ..Node::default()
            },
            Node {
                kind: Kind::Script,
                first_child: Id::new(1),
                ..Node::default()
            },
        ];
        let mut budget = Budget::new(&Policy::default());
        let Poll::Ready(Ok(program)) = poll(lower(
            &Storage::default(),
            &mut budget,
            source,
            CompileOptions::default(),
            &nodes,
        )) else {
            panic!("lowering {source} failed")
        };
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
    let number = |start, parent, next: Option<usize>| Node {
        kind: Kind::Number,
        token: Span {
            start,
            end: start + 1,
        },
        parent: Id::new(parent),
        next: next.and_then(Id::new),
        ..Node::default()
    };
    let mut nodes = [
        number(0, 5, Some(1)),
        number(4, 5, Some(4)),
        number(8, 4, Some(3)),
        number(13, 4, None),
        Node {
            kind: Kind::Binary,
            parent: Id::new(5),
            first_child: Id::new(2),
            token: Span { start: 10, end: 12 },
            subtree_start: 2,
            ..Node::default()
        },
        Node {
            kind: Kind::Conditional,
            parent: Id::new(6),
            first_child: Id::new(0),
            ..Node::default()
        },
        Node {
            kind: Kind::ExpressionStatement,
            parent: Id::new(7),
            first_child: Id::new(5),
            ..Node::default()
        },
        Node {
            kind: Kind::Script,
            first_child: Id::new(6),
            ..Node::default()
        },
    ];
    for (index, node) in nodes.iter_mut().take(4).enumerate() {
        node.subtree_start = u32::try_from(index).unwrap();
    }
    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
    let mut nodes = Vec::<Node>::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let a = add(Kind::Identifier, "a", &[]);
    let b = add(Kind::Identifier, "b", &[]);
    let discr = add(Kind::Number, "0", &[]);
    let stop = add(Kind::Break, "", &[]);
    let default = add(Kind::Default, "", &[stop]);
    let selector = add(Kind::Number, "1", &[]);
    let name = add(Kind::Identifier, r"\u0061", &[]);
    let repeat = add(Kind::Continue, "", &[name]);
    let case = add(Kind::Case, "", &[selector, repeat]);
    let switch = add(Kind::Switch, "", &[discr, default, case]);
    let test = add(Kind::Boolean, "false", &[]);
    let body = add(Kind::DoWhile, "", &[switch, test]);
    let inner = add(Kind::Label, "", &[b, body]);
    let outer = add(Kind::Label, "", &[a, inner]);
    add(Kind::Script, "", &[outer]);

    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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

/// Adjacent strings and `BigInt` constants share the pool without exposing
/// padding as digits. All compile-work cutoffs release the provisional image.
#[test]
fn bigint_pool() {
    let source = "'a'; 0x0123_4567_89ab_cdefn; 0n; 'b'";
    let mut nodes = Vec::new();
    let mut statements = Vec::new();
    for (kind, token) in [
        (Kind::String, "'a'"),
        (Kind::BigInt, "0x0123_4567_89ab_cdefn"),
        (Kind::BigInt, "0n"),
        (Kind::String, "'b'"),
    ] {
        let value = append(&mut nodes, source, kind, token, &[]);
        statements.push(append(
            &mut nodes,
            source,
            Kind::ExpressionStatement,
            "",
            &[value],
        ));
    }
    append(&mut nodes, source, Kind::Script, "", &statements);
    let host = Storage::default();
    let options = CompileOptions::default();
    let mut policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let Poll::Ready(Ok(program)) = poll(lower(&host, &mut budget, source, options, &nodes)) else {
        panic!("lowering failed")
    };
    for (index, ch) in [(0, b'a'), (3, b'b')] {
        let Some(Constant::String(text)) = program.constant(ConstantId(index)) else {
            panic!("missing string")
        };
        assert_eq!(
            program.text(text).unwrap().collect::<Vec<_>>(),
            [u16::from(ch)]
        );
    }
    let Some(Constant::BigInt(wide)) = program.constant(ConstantId(1)) else {
        panic!("missing wide integer")
    };
    assert_eq!(
        program.limbs(wide).unwrap().collect::<Vec<_>>(),
        [0x89ab_cdef, 0x0123_4567]
    );
    let Some(Constant::BigInt(zero)) = program.constant(ConstantId(2)) else {
        panic!("missing zero")
    };
    assert_eq!(program.limbs(zero).unwrap().len(), 0);
    for work in 0..budget.used(Resource::CompileWork) {
        policy.set(Resource::CompileWork, Limit::Finite(work));
        let mut budget = Budget::new(&policy);
        assert!(matches!(
            poll(lower(&host, &mut budget, source, options, &nodes)),
            Poll::Ready(Err(Fault::Exhausted(Resource::CompileWork)))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Block lexicals enter an inner scope, while var bindings are created at
/// script entry. Literal constants preserve isolated UTF-16 surrogates.
#[test]
fn block_bindings() {
    let source = r"{ let \u0061 = '\uD800'; var b; typeof (missing); }";
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let a = add(Kind::BindingIdentifier, r"\u0061", &[]);
    let value = add(Kind::String, r"'\uD800'", &[]);
    let binding = add(Kind::Binding, "", &[a, value]);
    let local = add(Kind::Let, "", &[binding]);
    let b = add(Kind::BindingIdentifier, "b", &[]);
    let binding = add(Kind::Binding, "", &[b]);
    let global = add(Kind::Var, "", &[binding]);
    let name = add(Kind::Identifier, "missing", &[]);
    let operand = add(Kind::Group, "", &[name]);
    let query = add(Kind::Unary, "typeof", &[operand]);
    let expr = add(Kind::ExpressionStatement, "", &[query]);
    let block = add(Kind::Block, "", &[local, global, expr]);
    add(Kind::Script, "", &[block]);

    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let outer = add(Kind::Identifier, "outer", &[]);
    let name = add(Kind::BindingIdentifier, "i", &[]);
    let one = add(Kind::Number, "1", &[]);
    let binding = add(Kind::Binding, "", &[name, one]);
    let init = add(Kind::Let, "", &[binding]);
    let test = add(Kind::Identifier, "i", &[]);
    let update = add(Kind::Empty, "", &[]);
    let discr = add(Kind::Identifier, "i", &[]);
    let zero = add(Kind::Number, "0", &[]);
    let label = add(Kind::Identifier, "outer", &[]);
    let repeat = add(Kind::Continue, "", &[label]);
    let case = add(Kind::Case, "", &[zero, repeat]);
    let shadow = add(Kind::BindingIdentifier, "i", &[]);
    let two = add(Kind::Number, "2", &[]);
    let binding = add(Kind::Binding, "", &[shadow, two]);
    let local = add(Kind::Const, "", &[binding]);
    let label = add(Kind::Identifier, "outer", &[]);
    let stop = add(Kind::Break, "", &[label]);
    let default = add(Kind::Default, "", &[local, stop]);
    let switch = add(Kind::Switch, "", &[discr, case, default]);
    let block = add(Kind::Block, "", &[switch]);
    let body = add(Kind::For, "", &[init, test, update, block]);
    let label = add(Kind::Label, "", &[outer, body]);
    add(Kind::Script, "", &[label]);
    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let one = add(Kind::Number, "1", &[]);
    let throw = add(Kind::Throw, "", &[one]);
    let body = add(Kind::Block, "", &[throw]);
    let name = add(Kind::BindingIdentifier, "e", &[]);
    let test = add(Kind::Identifier, "e", &[]);
    let stop = add(Kind::Break, "", &[]);
    let choose = add(Kind::If, "", &[test, stop]);
    let repeat = add(Kind::Continue, "", &[]);
    let block = add(Kind::Block, "", &[choose, repeat]);
    let catch = add(Kind::Catch, "", &[name, block]);
    let two = add(Kind::Number, "2", &[]);
    let expression = add(Kind::ExpressionStatement, "", &[two]);
    let finally = add(Kind::Block, "", &[expression]);
    let protected = add(Kind::Try, "", &[body, catch, finally]);
    let test = add(Kind::Boolean, "false", &[]);
    let outer = add(Kind::DoWhile, "", &[protected, test]);
    add(Kind::Script, "", &[outer]);

    let mut budget = Budget::new(&Policy::default());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
    assert_eq!(program.instruction(*inner), Some(Instruction::EnterScope));
    assert_eq!(finalizers, [Register(2)]);
}

/// Key coercion precedes the value, and a final elision extends the
/// length of the array without defining a property for the absent index.
#[test]
fn literal_property_order() {
    let source = "[,{[x]: y, __proto__: null, ...z},,]";
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let before = add(Kind::Hole, "", &[]);
    let x = add(Kind::Identifier, "x", &[]);
    let key = add(Kind::ComputedName, "", &[x]);
    let y = add(Kind::Identifier, "y", &[]);
    let data = add(Kind::Property, "", &[key, y]);
    let key = add(Kind::PropertyName, "__proto__", &[]);
    let null = add(Kind::Null, "null", &[]);
    let proto = add(Kind::PrototypeSetter, "", &[key, null]);
    let z = add(Kind::Identifier, "z", &[]);
    let spread = add(Kind::Spread, "", &[z]);
    let object = add(Kind::Object, "", &[data, proto, spread]);
    let after = add(Kind::Hole, "", &[]);
    let array = add(Kind::Array, "", &[before, object, after]);
    let stmt = add(Kind::ExpressionStatement, "", &[array]);
    add(Kind::Script, "", &[stmt]);
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut Budget::new(&Policy::default()),
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let object = add(Kind::Identifier, "o", &[]);
    let key = add(Kind::Identifier, "k", &[]);
    let lhs = add(Kind::Member, "[", &[object, key]);
    let x = add(Kind::Identifier, "n", &[]);
    let rhs = add(Kind::PostfixUpdate, "++", &[x]);
    let assignment = add(Kind::Assignment, "??=", &[lhs, rhs]);
    let expr = add(Kind::ExpressionStatement, "", &[assignment]);
    add(Kind::Script, "", &[expr]);
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut Budget::new(&Policy::default()),
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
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
            target: Target(11)
        }
    );
    assert!(matches!(
        code(9),
        Instruction::StoreName {
            src: Register(3),
            ..
        }
    ));
    assert_eq!(
        code(10),
        Instruction::SetProperty {
            object,
            key,
            value,
            strict: false
        }
    );
    assert_eq!(
        code(11),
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
    let mut nodes = Vec::new();
    let mut add =
        |kind, token: &str, children: &[usize]| append(&mut nodes, source, kind, token, children);
    let name = add(Kind::BindingIdentifier, "make", &[]);
    let param = add(Kind::BindingIdentifier, "x", &[]);
    let value = add(Kind::Number, "4", &[]);
    let default = add(Kind::DefaultValue, "=", &[param, value]);
    let list = add(Kind::Parameters, "", &[default]);
    let target = add(Kind::BindingIdentifier, "x", &[]);
    let binding = add(Kind::Binding, "", &[target]);
    let var = add(Kind::Var, "", &[binding]);
    let empty = add(Kind::Parameters, "", &[]);
    let capture = add(Kind::Identifier, "x", &[]);
    let arrow = add(Kind::Arrow, "=>", &[empty, capture]);
    let ret = add(Kind::Return, "", &[arrow]);
    let body = add(Kind::Block, "", &[var, ret]);
    let func = add(Kind::FunctionDeclaration, "", &[name, list, body]);
    add(Kind::Script, "", &[func]);
    nodes[func].span = Span {
        start: 0,
        end: u32::try_from(source.len()).unwrap(),
    };
    nodes[arrow].span = Span {
        start: u32::try_from(source.find("()").unwrap()).unwrap(),
        end: nodes[func].span.end - 1,
    };
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut Budget::new(&Policy::default()),
        source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
    assert_eq!(program.sections().functions, 2);
    let outer = program.function(FunctionId(0)).unwrap();
    let inner = program.function(FunctionId(1)).unwrap();
    assert_eq!(outer.kind, FunctionKind::Normal);
    assert_eq!(outer.length, 0);
    assert_eq!(outer.registers, 2);
    assert_eq!(inner.kind, FunctionKind::Arrow);
    assert_eq!(inner.registers, 1);
    assert_eq!(
        Span {
            start: inner.source_start,
            end: inner.source_end
        }
        .text(program.source().unwrap()),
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
