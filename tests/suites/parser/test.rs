#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt::Write;
use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_parser::{
    EvalScope, GrammarSyntax, Kind, Node, NodeHost, ParseError, ParseFrame, ParseFrameHost,
    PatternHost, PatternSlot, RegExpSyntax, parse, parse_eval,
};
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};

#[derive(Default)]
struct Storage {
    requests: AtomicUsize,
    fail_at: usize,
    mode: Mode,
    cancelled: AtomicBool,
    resize: Option<(usize, Arc<AtomicIsize>)>,
}

impl Storage {
    async fn syntax<T>(&self, slots: usize) -> io::Result<Views<T>>
    where
        T: Default + Clone,
    {
        let mut data = self.slots(slots).await?;
        let count = data.len();
        let mut delta = None;
        if let Some((request, change)) = &self.resize
            && *request == self.requests.load(Relaxed)
        {
            data.push(T::default());
            delta = Some(Arc::clone(change));
        }
        Ok(Views {
            data,
            count,
            delta,
            checked: false,
        })
    }

    async fn slots<T>(&self, n: usize) -> io::Result<Vec<T>>
    where
        T: Default + Clone,
    {
        let index = self.requests.fetch_add(1, Relaxed) + 1;
        if self.fail_at == index {
            match self.mode {
                Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
                Mode::Short => return Ok(vec![T::default(); n - 1]),
                Mode::Suspend => pending::<()>().await,
            }
        }
        Ok(vec![T::default(); n])
    }
}

impl Cancellation for Storage {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl PatternHost for Storage {
    type Error = io::Error;
    type PatternBuffer = Vec<PatternSlot>;
    async fn regexp_pattern(&self, slots: usize) -> io::Result<Self::PatternBuffer> {
        self.slots(slots).await
    }
}

impl NodeHost for Storage {
    type Error = io::Error;
    type ParseNodes = Views<Node>;
    async fn parse_nodes(&self, slots: usize) -> io::Result<Self::ParseNodes> {
        self.syntax(slots).await
    }
}

impl ParseFrameHost for Storage {
    type Error = io::Error;
    type ParseFrames = Views<ParseFrame>;
    async fn parse_frames(&self, slots: usize) -> io::Result<Self::ParseFrames> {
        self.syntax(slots).await
    }
}

struct Views<T> {
    data: Vec<T>,
    count: usize,
    delta: Option<Arc<AtomicIsize>>,
    checked: bool,
}

impl<T> Views<T> {
    fn length(&self) -> usize {
        if self.checked
            && let Some(delta) = &self.delta
        {
            return self.count.checked_add_signed(delta.load(Relaxed)).unwrap();
        }
        self.count
    }
}

impl<T> AsRef<[T]> for Views<T> {
    fn as_ref(&self) -> &[T] {
        &self.data[..self.length()]
    }
}

impl<T> AsMut<[T]> for Views<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let length = self.length();
        self.checked = true;
        &mut self.data[..length]
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Refuse,
    Short,
    Suspend,
}

fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

/// Function names, parameters and bodies use distinct Yield and Await contexts.
/// Escapes cannot bypass restrictions, including the module-wide await ban.
#[test]
fn identifier_contexts() {
    let host = Storage::default();
    for (source, module, valid) in [
        ("function* yield() { yield; }", false, true),
        ("async function await() { await 0; }", false, true),
        ("(function* yield() {})", false, false),
        ("(async function await() {})", false, false),
        (
            "function* g() { (function yield() {}); () => yield; }",
            false,
            true,
        ),
        (
            "async function f() { (function await() {}); () => await; }",
            false,
            true,
        ),
        ("async function f() { function await() {} }", false, false),
        ("function* g() { function yield() {} }", false, false),
        ("async function f(x = await 0) {}", false, false),
        ("function* g(x = yield) {}", false, false),
        ("(async (x = await) => x)", false, false),
        (r"function* g() { (yi\u0065ld) => 0; }", false, false),
        ("function f(x = async () => await 0) {}", false, true),
        (
            "async function f() { class C { [await x] = 0 } }",
            false,
            true,
        ),
        ("class C { static { await: ; } }", false, false),
        ("function f() { var await; }", false, true),
        ("function f() { var await; }", true, false),
        (r"function f() { var aw\u0061it; }", true, false),
        (r"obj.\u0069nstanceof;", false, true),
        (
            r"function impl\u0065ments() { 'use strict'; }",
            false,
            false,
        ),
        ("function eval() { 'use strict'; }", false, false),
        ("function f(arguments) { 'use strict'; }", false, false),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let result = run(parse(&host, &mut budget, source, module, false));
        if valid {
            result.unwrap_or_else(|e| panic!("{source}: {e}"));
        } else {
            assert!(matches!(result, Err(ParseError::Syntax(_))), "{source}");
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Arrows inherit lexical references. Computed names and field initializers
/// use different scopes, and strict delete looks through parentheses.
#[test]
fn lexical_contexts() {
    let host = Storage::default();
    for source in [
        "function f() { () => new.target; }",
        "class C extends B { constructor() { () => super(); } }",
        "({ m(x = super.x) { () => super.y; } })",
        "class C { x = () => super.x; static { new.target; super.x; } }",
        "class C { [arguments] = function() { arguments; }; }",
        "class C { static { arguments: ; } }",
        "'use strict'; delete (0, x);",
        "class C { #x; m() { delete this.#x.y; } }",
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for source in [
        "() => new.target",
        "function f() { super.x; }",
        "({ m() { super(); } })",
        "class C { constructor() { () => super(); } }",
        "class C extends B { constructor() { (function() { super.x; }); } }",
        "class C { [new.target]() {} }",
        "class C { [super.x] = 0; }",
        r"class C { x = () => arg\u0075ments; }",
        "class C { static { ({arguments}); } }",
        "'use strict'; delete (((x)));",
        "class C { #x; m() { delete (this?.#x); } }",
    ] {
        let mut budget = Budget::new(&Policy::default());
        let result = run(parse(&host, &mut budget, source, false, false));
        assert!(matches!(result, Err(ParseError::Syntax(_))), "{source}");
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Eval inherits only lexical permissions of the nearest this binding.
/// Its grammar still excludes top-level return, await and module declarations.
#[test]
fn eval_lexical_context() {
    let host = Storage::default();
    for (source, scope, strict, valid) in [
        ("new.target", EvalScope::Global, false, false),
        ("()=>new.target", EvalScope::Function, true, true),
        ("super.x", EvalScope::Function, false, false),
        ("()=>super.x", EvalScope::Method, false, true),
        ("super()", EvalScope::Method, true, false),
        ("()=>super()", EvalScope::DerivedConstructor, true, true),
        (
            "(function(){super()})",
            EvalScope::DerivedConstructor,
            true,
            false,
        ),
        ("super.x", EvalScope::Initializer, true, true),
        ("()=>arguments", EvalScope::Initializer, true, false),
        (
            "function f(){arguments}",
            EvalScope::Initializer,
            true,
            true,
        ),
        ("return 3", EvalScope::Function, false, false),
        ("await 3", EvalScope::Method, false, false),
        ("export {}", EvalScope::Function, true, false),
        ("delete x", EvalScope::Function, false, true),
        ("delete x", EvalScope::Function, true, false),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let result = run(parse_eval(
            &host,
            &mut budget,
            source,
            strict,
            scope,
            |_, _| Ok(false),
        ));
        if valid {
            let tree = result.unwrap_or_else(|e| panic!("{source}: {e}"));
            assert_eq!(budget.used(Resource::MemoryBytes), tree.storage_bytes());
        } else {
            assert!(matches!(result, Err(ParseError::Syntax(_))), "{source}");
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Direct eval checks only free private names. A lookup fault preserves
/// its type, releases parser storage and leaves nonterminal errors retryable.
#[test]
fn captured_private_lookup() {
    let host = Storage::default();
    let source = "class D { #inner; read(o){return this.#inner + o.#outer} }";
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let failure = run(parse_eval(
            &host,
            &mut budget,
            source,
            true,
            EvalScope::Method,
            |_, name| {
                assert_eq!(name, "#outer");
                Err(Fault::Capacity)
            },
        ));
        assert!(matches!(failure, Err(ParseError::Fault(Fault::Capacity))));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let tree = run(parse_eval(
            &host,
            &mut budget,
            source,
            true,
            EvalScope::Method,
            |_, name| Ok(name == "#outer"),
        ))
        .unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), tree.storage_bytes());
    }
}

/// Grammar scratch must be gone before private lookup. A resolver fault or
/// exhaustion during the following regexp check must release the whole tree.
#[test]
fn private_lookup_and_regexp_share_the_grammar_budget() {
    let host = Storage::default();
    let source = "this.#p && /(?<x>a+)b/u";
    for mut policy in [Policy::default(), Policy::permissive()] {
        let read = |budget: &mut Budget| {
            run(parse_eval(
                &host,
                budget,
                source,
                true,
                EvalScope::Method,
                |_, name| Ok(name == "#p"),
            ))
        };
        let mut budget = Budget::new(&policy);
        let bytes = read(&mut budget).unwrap().storage_bytes();
        let total = budget.used(Resource::ParseWork);

        let mut budget = Budget::new(&policy);
        let refused = run(parse_eval(
            &host,
            &mut budget,
            source,
            true,
            EvalScope::Method,
            |budget, name| {
                assert_eq!(name, "#p");
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);

                Err(Fault::Host(io::ErrorKind::Interrupted.into()))
            },
        ));
        assert!(
            matches!(refused, Err(ParseError::Fault(Fault::Host(e))) if e.kind() == io::ErrorKind::Interrupted)
        );
        let spent = budget.used(Resource::ParseWork);
        assert!(spent > 0 && spent < total);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        for cap in [spent, total - 1] {
            policy.set(Resource::ParseWork, Limit::Finite(cap));
            let mut budget = Budget::new(&policy);
            assert!(matches!(
                read(&mut budget),
                Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        policy.set(Resource::ParseWork, Limit::Finite(total));
        let mut budget = Budget::new(&policy);
        let tree = read(&mut budget).unwrap();
        assert_eq!(tree.storage_bytes(), bytes);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(budget.used(Resource::ParseWork), total);
        assert_eq!(tree.nodes().unwrap().last().unwrap().kind, Kind::Script);
    }
}

/// Binary precedence, source ranges and child order survive stack unwinding.
#[test]
fn arithmetic() {
    let source = "1 + 2 * 3;";
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
    let nodes = tree.nodes().unwrap();
    assert_eq!(
        nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
        [
            Kind::Number,
            Kind::Number,
            Kind::Number,
            Kind::Binary,
            Kind::Binary,
            Kind::ExpressionStatement,
            Kind::Script
        ]
    );
    assert_eq!(nodes[3].token.text(source), Some("*"));
    assert_eq!(nodes[4].span.text(source), Some("1 + 2 * 3"));
    assert_eq!(nodes[0].next.unwrap().index(), 3);
    assert_eq!(budget.used(Resource::MemoryBytes), 8 * size_of::<Node>());
}

/// Dangling else binds to the nearest if, and omitted for fields retain
/// their position without manufacturing an expression or a guest binding.
#[test]
fn statement_children() {
    let source = "for (;true;) if (x) if (y) break; else continue;";
    let tree = run(parse(
        &Storage::default(),
        &mut Budget::new(&Policy::default()),
        source,
        false,
        false,
    ))
    .unwrap();
    let nodes = tree.nodes().unwrap();
    assert_eq!(
        nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
        [
            Kind::Empty,
            Kind::Boolean,
            Kind::Empty,
            Kind::Identifier,
            Kind::Identifier,
            Kind::Break,
            Kind::Continue,
            Kind::If,
            Kind::If,
            Kind::For,
            Kind::Script
        ]
    );
    assert_eq!(
        nodes[7].span.text(source),
        Some("if (y) break; else continue;")
    );
    assert_eq!(nodes[0].span.text(source), Some(""));
    assert_eq!(nodes[2].span.text(source), Some(""));
}

/// Restricted productions, ASI, directives, lexical declarations and
/// Annex B extensions depend on statement position and inherited context.
#[test]
fn statement_contexts() {
    let host = Storage::default();
    for source in [
        "a: b: do { if (c) continue a; break b; } while (false) debugger",
        r"a: while (false) continue \u0061",
        "L: { break L; } L: ;",
        r"a: b: for (;;) { continue \u{000061}; break b; }",
        "L: { function f() { L: { break L; } } break L; }",
        "L: { class C { static { L: { break L; } } } break L; }",
        "a: { aa: { aaa: { break a; } break aa; } }",
        "switch(x) { case 0: default: break; case 1: throw x; }",
        "try {} catch ({a}) {} finally {} try {} catch {}",
        "if (x) function f() {} else function g() {}",
        "a: b: function f() {}",
        "if (true) let\nx; let\nfunction f() {}",
        "{ 'use strict'; with(x); }",
        "('use strict'); with(x);",
        "function f() { return /*\n*/ 1 }",
        "for (var name = 1 in obj) ;",
        "for (let in obj); for (let of of list);",
        "for (const {a} of list); for (var [x] in obj);",
        "for (using of list); for (using of = null;;);",
        "{ using a = null; }",
        "async function f() { for await (async of list); for (await using x of list); }",
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|error| panic!("{source:?}: {error}"));
    }
    for source in [
        "return",
        "throw\n1",
        "throw;",
        "if (x)",
        "try {}",
        "try {} catch () {}",
        "switch(x){default:default:}",
        "break;",
        "continue;",
        "switch(x){default:continue;}",
        "a: { while (true) continue a; }",
        "a: b: { while (true) continue a; }",
        "a: ; if (true) break a;",
        "a: { class C { static { break a; } } }",
        "while (true) { function f() { continue; } }",
        r"foo: { f\u{000000000000006f}o: ; }",
        "a: { break\na; }",
        "a: while (true) { function f() { break a; } }",
        r"a: { \u0061: ; }",
        "if (x) a: b: function f() {}",
        "'use strict'; if (x) function f() {}",
        "if (x) let\n[a];",
        "if (x) const y=0;",
        "'a'; 'use strict'; with(x);",
        "function f() { 'use strict'; with(x); }",
        "for (a\nb\nc);",
        "for (a of x,y);",
        "for (let.x of list);",
        "for (let x=1 in obj);",
        "for (var [x]=a in obj);",
        "for (var x=1 of list);",
        "'use strict'; for (var x=1 in obj);",
        "for (var a,b in obj);",
        "for (const x;;);",
        "for await (x of list);",
        "async function f(){for await(x in obj);}",
        "using x=null;",
        "switch(x){case 0: using y=null;}",
        "for (using x in obj);",
        "for (using of of list);",
    ] {
        let mut budget = Budget::new(&Policy::default());
        let result = run(parse(&host, &mut budget, source, false, false));
        assert!(matches!(result, Err(ParseError::Syntax(_))), "{source:?}");
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Deep nesting and destruction both use the host's flat storage.
#[test]
fn nesting() {
    let n = 10_000;
    let source = format!("{}1{}", "(".repeat(n), ")".repeat(n));
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::permissive());
    let tree = run(parse(&host, &mut budget, &source, false, false)).unwrap();
    assert_eq!(tree.nodes().unwrap().len(), n + 3);
}

/// Binary powers, assignments, and conditional branches nest on the right.
#[test]
fn operators() {
    let host = Storage::default();
    for (source, expected) in [
        ("a = b += c || d", "a b c d || += ="),
        ("++a ** b-- ** -c", "a ++ b -- c - ** **"),
        ("a ? b=c : d ? e : f", "a b c = d e f ? ?"),
        ("(a ?? b) || c && d", "a b ?? c d && ||"),
        ("a - b - c << d / e", "a b - c - d e / <<"),
        ("(-a) ** -b", "a - b - **"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
        let mut tokens = Vec::new();
        for node in tree.nodes().unwrap() {
            let token = node.token.text(source).unwrap();
            if !token.is_empty() {
                tokens.push(token);
            }
        }
        assert_eq!(tokens.join(" "), expected, "{source}");
    }
}

/// A sloppy for-in initializer can end with a bare yield. Parentheses
/// and the middle arm of a conditional each re-enable the binary in operator.
#[test]
fn yield_in_loop_head() {
    let host = Storage::default();
    for (head, bare) in [
        ("yield", true),
        ("a ? b in c : yield", true),
        ("yield (b in c)", false),
    ] {
        let source = format!("function* f() {{ for (var x = {head} in obj) ; }}");
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, &source, false, false)).unwrap();
        let nodes = tree.nodes().unwrap();
        assert!(nodes.iter().any(|n| n.kind == Kind::ForIn));
        let value = nodes.iter().find(|n| n.kind == Kind::Yield).unwrap();
        assert_eq!(value.first_child.is_none(), bare);
        assert!(matches!(
            run(parse(
                &host,
                &mut Budget::new(&Policy::default()),
                &source,
                false,
                true
            )),
            Err(ParseError::Syntax(_))
        ));
    }
}

/// Identical async heads resolve to argument values or bindings after the closing token.
#[test]
fn arrow_cover() {
    let host = Storage::default();
    for (source, root, first, rest) in [
        (
            "async(x = y, ...z)",
            Kind::Call,
            Kind::Assignment,
            Kind::Spread,
        ),
        (
            "async(x = y, ...z) => await x",
            Kind::AsyncArrow,
            Kind::DefaultValue,
            Kind::Rest,
        ),
        (
            "(x = y, ...z) => x",
            Kind::Arrow,
            Kind::DefaultValue,
            Kind::Rest,
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
        let nodes = tree.nodes().unwrap();
        let expression = nodes[nodes.len() - 3];
        assert_eq!(expression.kind, root);
        let mut args = nodes[expression.first_child.unwrap().index()];
        if root != Kind::Arrow {
            assert_eq!(args.token.text(source), Some("async"));
            args = nodes[args.next.unwrap().index()];
        }
        if root != Kind::Call {
            assert_eq!(args.kind, Kind::Parameters);
            args = nodes[args.first_child.unwrap().index()];
        }
        assert_eq!(args.kind, first);
        assert_eq!(nodes[args.next.unwrap().index()].kind, rest);
    }
}

/// Ungrouped logical mixtures, unary power bases and malformed covers are syntax errors.
#[test]
fn restricted_expressions() {
    let host = Storage::default();
    for source in [
        "a || b ?? c",
        "a && b ?? c",
        "a ?? b || c",
        "a ?? b && c",
        "a ** -b ** c",
        "+a ** b",
        "typeof a ** b",
        "async () => await a ** b",
        "()",
        "(a,)",
        "(...a)",
        "a + (b) => c",
        "(...a,) => a",
        "async(...a,b) => b",
        "async a\n=> c",
        "x\n=> x",
        "(a,b)\n=> x",
        "x ? y,z : w",
        "new -x",
        "new ++x",
        "async () => new await x",
        "function* f(){ yield in x; }",
        "function* f(){ for (var x = yield* in obj); }",
        "'use strict'; a() = b",
        "new (a)?.b",
        "![x] = y",
    ] {
        let mut budget = Budget::new(&Policy::default());
        let result = run(parse(&host, &mut budget, source, false, false));
        assert!(matches!(result, Err(ParseError::Syntax(_))), "{source}");
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// When doubling would exceed a live-byte quota, one more syntax slot
/// is enough. The old buffer remains charged until its contents are copied.
#[test]
fn exact_growth() {
    let source = "1;2;3;4;";
    let peak = (8 + 9) * size_of::<Node>() + 8 * size_of::<ParseFrame>();
    let host = Storage::default();
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(peak));
    let mut budget = Budget::new(&policy);
    let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
    assert_eq!(tree.nodes().unwrap().len(), 9);
    assert_eq!(budget.used(Resource::MemoryBytes), 9 * size_of::<Node>());
    policy.set(Resource::MemoryBytes, Limit::Finite(peak - 1));
    let mut budget = Budget::new(&policy);
    let result = run(parse(&host, &mut budget, source, false, false));
    assert!(matches!(
        result,
        Err(ParseError::Fault(Fault::Exhausted(Resource::MemoryBytes)))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Every initial request and growth can fail, suspend, be cancelled or
/// dropped without leaking reservations or exposing a partial tree.
#[test]
fn storage_failures() {
    let source = "(((((((((/3/)))))))))";
    for policy in [Policy::default(), Policy::permissive()] {
        let count = Storage::default();
        run(parse(
            &count,
            &mut Budget::new(&policy),
            source,
            false,
            false,
        ))
        .unwrap();
        assert!(count.requests.load(Relaxed) >= 5);
        for fail_at in 1..=count.requests.load(Relaxed) {
            for mode in [Mode::Refuse, Mode::Short, Mode::Suspend] {
                let host = Storage {
                    fail_at,
                    mode,
                    ..Storage::default()
                };
                let mut budget = Budget::new(&policy);
                {
                    let mut future = pin!(parse(&host, &mut budget, source, false, false));
                    let mut cx = Context::from_waker(Waker::noop());
                    let result = future.as_mut().poll(&mut cx);
                    match mode {
                        Mode::Refuse => assert!(matches!(
                            result,
                            Poll::Ready(Err(ParseError::Fault(Fault::Host(_))))
                        )),
                        Mode::Short => assert!(matches!(
                            result,
                            Poll::Ready(Err(ParseError::Fault(Fault::Capacity)))
                        )),
                        Mode::Suspend => {
                            assert!(result.is_pending());
                            host.cancelled.store(true, Relaxed);
                            assert!(matches!(
                                future.poll(&mut cx),
                                Poll::Ready(Err(ParseError::Fault(Fault::Cancelled)))
                            ));
                        }
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                host.cancelled.store(false, Relaxed);
                run(parse(
                    &host,
                    &mut Budget::new(&policy),
                    source,
                    false,
                    false,
                ))
                .unwrap();
            }
            let host = Storage {
                fail_at,
                mode: Mode::Suspend,
                ..Storage::default()
            };
            let mut budget = Budget::new(&policy);
            assert!(
                pin!(parse(&host, &mut budget, source, false, false))
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// A new or grown buffer must keep its reserved length after validation.
/// Refusal releases every slot and permits retry on the same budget.
#[test]
fn changed_views() {
    let source = "(((((((((1)))))))));2;3;4;";
    for policy in [Policy::default(), Policy::permissive()] {
        let count = Storage::default();
        run(parse(
            &count,
            &mut Budget::new(&policy),
            source,
            false,
            false,
        ))
        .unwrap();
        assert!(count.requests.load(Relaxed) >= 4);
        for request in 1..=count.requests.load(Relaxed) {
            for delta in [-1, 1] {
                let host = Storage {
                    resize: Some((request, Arc::new(AtomicIsize::new(delta)))),
                    ..Storage::default()
                };
                let mut budget = Budget::new(&policy);
                let result = run(parse(&host, &mut budget, source, false, false));
                assert!(matches!(result, Err(ParseError::Fault(Fault::Capacity))));
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
                assert_eq!(budget.used(Resource::MemoryBytes), tree.storage_bytes());
            }
        }
    }
}

/// The resolver can change the host's next immutable node view. Publication
/// must recheck the entire reservation, even when all used nodes still fit.
#[test]
fn changed_nodes_during_private_resolution() {
    let source = "this.#p;";
    for policy in [Policy::default(), Policy::permissive()] {
        for delta in [-1, 1] {
            let change = Arc::new(AtomicIsize::new(0));
            let host = Storage {
                resize: Some((1, Arc::clone(&change))),
                ..Storage::default()
            };
            let mut budget = Budget::new(&policy);
            let result = run(parse_eval(
                &host,
                &mut budget,
                source,
                true,
                EvalScope::Method,
                |_, name| {
                    assert_eq!(name, "#p");
                    change.store(delta, Relaxed);
                    Ok(true)
                },
            ));
            assert!(matches!(result, Err(ParseError::Fault(Fault::Capacity))));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);

            let spent = budget.used(Resource::ParseWork);
            change.store(0, Relaxed);
            let tree = run(parse_eval(
                &host,
                &mut budget,
                source,
                true,
                EvalScope::Method,
                |_, name| Ok(name == "#p"),
            ))
            .unwrap();
            assert_eq!(budget.used(Resource::ParseWork), 2 * spent);
            assert_eq!(budget.used(Resource::MemoryBytes), tree.storage_bytes());
            assert!(tree.nodes().unwrap().len() < tree.storage_bytes() / size_of::<Node>());
        }
    }
}

/// Once returned, a tree retains its exact charge even when the host
/// changes an unused portion of the node buffer before lowering.
#[test]
fn tree_charge() {
    for policy in [Policy::default(), Policy::permissive()] {
        let change = Arc::new(AtomicIsize::new(0));
        let host = Storage {
            resize: Some((1, Arc::clone(&change))),
            ..Storage::default()
        };
        let mut budget = Budget::new(&policy);
        let tree = run(parse(&host, &mut budget, "42;     ", false, false)).unwrap();
        let charged = budget.used(Resource::MemoryBytes);
        assert_eq!(charged, 8 * size_of::<Node>());
        assert_eq!(tree.nodes().unwrap().len(), 3);
        for delta in [-1, 1] {
            change.store(delta, Relaxed);
            assert!(tree.nodes().is_none());
            assert_eq!(tree.storage_bytes(), charged);
        }
    }
}

fn scope_cases(module: bool, cases: &[(bool, &str)]) {
    let host = Storage::default();
    for &(accepted, source) in cases {
        let mut budget = Budget::new(&Policy::default());
        match run(parse(&host, &mut budget, source, module, false)) {
            Ok(tree) => {
                assert!(accepted, "unexpected acceptance of {source}");
                assert!(
                    tree.nodes()
                        .unwrap()
                        .iter()
                        .all(|node| node.scratch.is_none())
                );
            }
            Err(ParseError::Syntax(offset)) => {
                assert!(!accepted, "unexpected error at {offset} in {source}");
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
            Err(error) => panic!("{error} in {source}"),
        }
    }
}

/// Lexical conflicts follow block boundaries, var hoisting, parameter
/// uniqueness and the narrow Annex B exceptions for Script code.
#[test]
fn script_declarations() {
    scope_cases(
        false,
        &[
            (false, "let x; if (true) { var x; }"),
            (false, "{ var x; } let x;"),
            (true, "{ let x; } var x;"),
            (false, "const {a: [x], b: \\u0078} = o;"),
            (true, "var {a: [x], b: x} = o;"),
            (false, "let [\\u006cet] = [];"),
            (false, "switch (n) {case 1: let x; default: let x;}"),
            (false, "for (let {x} of a) { var x; }"),
            (true, "for (const x of a) { let x; }"),
            (true, "try {} catch (x) { var x; }"),
            (true, "'use strict'; try {} catch (x) { var x; }"),
            (false, "try {} catch ([x]) { { var x; } }"),
            (false, "try {} catch ([x, x]) {}"),
            (false, "try {} catch (x) { function x() {} }"),
            (true, "'use strict'; function f() {} function* f() {}"),
            (true, "{ function f() {} function f() { 'use strict'; } }"),
            (false, "{ function f() {} function* f() {} }"),
            (false, "'use strict'; { function f() {} function f() {} }"),
            (true, "let f; if (true) function f() {}"),
            (true, "let x; function f() { var x; }"),
            (true, "let x; class C { static { var x; } }"),
            (false, "class C { static { let x; { var x; } } }"),
            (true, "function f(x, x) { var x; }"),
            (true, "function* f(x, x) {}"),
            (true, "async function f(x, x) {}"),
            (true, "async function* f(x, x) {}"),
            (false, "function f(x, x) { 'use strict'; }"),
            (false, "function f(x, x, y=0) {}"),
            (false, "function f(x, ...x) {}"),
            (false, "(x, x) => x;"),
            (false, "({ f(x, x) {} });"),
            (true, "function f({x}) { { let x; } }"),
            (false, "function f({x}) { let x; }"),
            (true, "let f = function f(f) { var f; };"),
            (false, "let C; class C {}"),
            (true, "let C = class C {};"),
        ],
    );
}

/// Annex B can copy a sloppy block function to the variable environment only
/// if a var there would be valid and would not replace a formal parameter.
#[test]
fn block_function_bindings() {
    use jillclimb_parser::Legacy::{
        BodyVar, ExistingVar, GlobalVar, None, RepeatedFunction, RepeatedVar,
    };

    let host = Storage::default();
    for (source, expected) in [
        ("function f() {}", &[None][..]),
        ("{function f() {'use strict'}}", &[GlobalVar]),
        ("{function f() {}} let f", &[None]),
        (r"{function f() {}} if (false) {var \u0066}", &[ExistingVar]),
        ("var f; if (true) function f() {}", &[ExistingVar]),
        (
            "{function f() {}} function g(){ var f }",
            &[GlobalVar, None],
        ),
        ("'use strict'; {function f() {}}", &[None]),
        ("{let f; {function f() {}}}", &[None]),
        ("{let f;} {function f() {}}", &[GlobalVar]),
        ("{function f() {} {function f() {}}}", &[GlobalVar, None]),
        (
            "{function f() {} function f() {}}",
            &[GlobalVar, RepeatedVar],
        ),
        (
            "let f; {function f() {} function f() {}}",
            &[None, RepeatedFunction],
        ),
        ("{label: function f() {}}", &[GlobalVar]),
        ("try {} catch(f) {{function f() {}}}", &[GlobalVar]),
        ("try {} catch({f}) {{function f() {}}}", &[None]),
        ("for(let f of xs) {function f() {}}", &[None]),
        (
            "switch(x){case 0: function f(){} default: function g(){}}",
            &[GlobalVar, GlobalVar],
        ),
        (
            "if(x) function f(){} else function f(){}",
            &[GlobalVar, GlobalVar],
        ),
        ("function outer(){if(x) function f(){}}", &[BodyVar, None]),
        ("function outer(){function f(){}}", &[None, None]),
        (
            "function outer(){var f; {function f(){}}}",
            &[BodyVar, None],
        ),
        (r"function outer({f}){{function \u0066(){}}}", &[None, None]),
        ("let f; () => {{function f(){}}}", &[BodyVar]),
    ] {
        let tree = run(parse(
            &host,
            &mut Budget::new(&Policy::default()),
            source,
            false,
            false,
        ))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
        let functions: Vec<_> = tree
            .nodes()
            .unwrap()
            .iter()
            .filter(|node| node.kind == Kind::FunctionDeclaration)
            .map(|node| node.legacy)
            .collect();
        assert_eq!(functions, expected, "{source}");
    }
}

/// Only the last var-scoped function of each name is instantiated.
/// A formal parameter still suppresses the additional Annex B binding.
#[test]
fn hoisted_function_bindings() {
    use jillclimb_parser::Legacy::{BodyVar, ExistingVar, None, Overridden};

    let host = Storage::default();
    for (source, expected) in [
        (
            r"function f(){} var f; function g(){} a:b:function \u0066(){}",
            &[Overridden, None, None][..],
        ),
        (
            "'use strict'; async function f(){} function* f(){} async function* f(){} function f(){}",
            &[Overridden, Overridden, Overridden, None],
        ),
        (
            "function f(){} { function f(){} } function f(){}",
            &[Overridden, ExistingVar, None],
        ),
        (
            "function f() { function f() {} } var x = function f(){}",
            &[None, None, None],
        ),
        (
            r"function outer(f, f) { function f(){} { function f(){} } function \u0066(){} }",
            &[Overridden, None, None, None],
        ),
        (
            "function outer() { function f(){} { function f(){} } function f(){} }",
            &[Overridden, BodyVar, None, None],
        ),
        (
            "'use strict'; ({f}) => { async function* f(){} var f; function f(){} }",
            &[Overridden, None, None],
        ),
        (
            "class C { static { function f(){} var f; function f(){} } }",
            &[Overridden, None],
        ),
    ] {
        let tree = run(parse(
            &host,
            &mut Budget::new(&Policy::default()),
            source,
            false,
            false,
        ))
        .unwrap_or_else(|error| panic!("{source} failed with {error}"));
        let functions: Vec<_> = tree
            .nodes()
            .unwrap()
            .iter()
            .filter(|node| node.kind.is_function())
            .map(|node| node.legacy)
            .collect();
        assert_eq!(functions, expected, "{source}");
    }
    scope_cases(
        false,
        &[
            (false, "function f(){} function f(){} let f"),
            (false, "let f; function f(){} function f(){}"),
            (false, "function f(){ let a; let a } function f(){}"),
            (false, "function o(){function f(){let a, a} function f(){}}"),
            (false, "function o(){let f; function f(){} function f(){}}"),
            (false, "function o(){function f(){} function f(){} let f}"),
            (false, "function o(f){function f(){} function f(){} let f}"),
            (
                false,
                "function o(){'use strict'; {function f(){} function f(){}}}",
            ),
        ],
    );
    scope_cases(true, &[(false, "function f(){} function f(){}")]);
}

/// Local exports may refer to hoisted vars or imports. Re-exports do
/// not require local bindings and module functions are lexical.
#[test]
fn module_declarations() {
    scope_cases(
        true,
        &[
            (true, "export {x}; { var x; }"),
            (true, "import {x as y} from 'm'; export {y};"),
            (true, "export {x} from 'm';"),
            (true, "export default function f() {} export {f};"),
            (false, "export {x}; { let x; }"),
            (false, "export {x}; function f() { var x; }"),
            (false, "import * as x from 'm'; var x;"),
            (false, "import x, {y as x} from 'm';"),
            (false, "function f() {} var f;"),
            (false, "function f() {} function f() {}"),
            (
                true,
                "export const {a: [x, ...y]} = obj; export {x as z, y as w};",
            ),
            (true, "export default class C {} export {C as D};"),
            (false, "export default function () {} export {f};"),
            (false, "export default (function f() {}); export {f};"),
            (false, "export const {a: [x]} = obj; export {a};"),
            (false, "export function f() {} export {f};"),
            (false, "export const [x] = a; export {y as x} from 'm';"),
        ],
    );
}

/// Default and named bindings, arbitrary module names and attributes keep
/// distinct source spans, even for shorthand specifiers.
#[test]
fn import_entries() {
    let source = r#"import a, {"x y" as b, c,} from "local" with { type: "json", };"#;
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, true, false)).unwrap();
    let tokens: Vec<_> = tree
        .nodes()
        .unwrap()
        .iter()
        .map(|node| (node.kind, node.token.text(source).unwrap()))
        .collect();
    assert_eq!(
        tokens,
        [
            (Kind::BindingIdentifier, "a"),
            (Kind::BindingIdentifier, "b"),
            (Kind::NamedImport, r#""x y""#),
            (Kind::BindingIdentifier, "c"),
            (Kind::NamedImport, "c"),
            (Kind::String, r#""local""#),
            (Kind::String, r#""json""#),
            (Kind::ImportAttribute, "type"),
            (Kind::Import, ""),
            (Kind::Module, ""),
        ]
    );
}

/// Import phases have distinct syntax nodes. Context words by
/// themselves are still ordinary names for default imports.
#[test]
fn import_phases() {
    let host = Storage::default();
    for (source, kind) in [
        ("import source from 'm'", Kind::Import),
        ("import source, { x } from 'm'", Kind::Import),
        ("import defer, * as ns from 'm'", Kind::Import),
        ("import source from from 'm'", Kind::SourceImport),
        ("import source x from 'm'; export {x}", Kind::SourceImport),
        (
            "import defer * as x from 'm'; export {x}",
            Kind::DeferredImport,
        ),
        ("import('m')", Kind::ImportCall),
        ("import /*phase*/ . source ('m')", Kind::SourceImportCall),
        ("import.defer('m', {},)", Kind::DeferredImportCall),
        ("import.meta", Kind::ImportMeta),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, source, true, false)).unwrap();
        assert!(
            tree.nodes().unwrap().iter().any(|node| node.kind == kind),
            "{source}"
        );
    }
    scope_cases(
        true,
        &[
            (true, "import source source from 'm'"),
            (
                true,
                "import defer * as defer from 'm' with { type: 'json' }",
            ),
            (true, "import source from 'a' with { type: 'json' }"),
            (false, "import defer {x} from 'm'"),
            (false, "import defer x from 'm'"),
            (false, "import source * as x from 'm'"),
            (false, "import source x, {y} from 'm'"),
            (false, "import source x from 'm' with {}"),
            (false, "import source await from 'm'"),
            (false, "import defer * as eval from 'm'"),
            (false, "import source x from 'm'; let x"),
            (
                false,
                "import defer * as x from 'm'; import source x from 'n'",
            ),
            (
                false,
                "import defer * as x from 'm' with { a: '1', 'a': '2' }",
            ),
            (false, "{ import defer * as x from 'm' }"),
        ],
    );
    scope_cases(
        false,
        &[
            (false, "import source x from 'm'"),
            (false, "import defer * as x from 'm'"),
            (false, "import.meta"),
        ],
    );
}

/// Dynamic phase calls validate operands and suffixes in either goal
/// and never become ordinary, constructible or assignable calls.
#[test]
fn phase_import_expressions() {
    for module in [false, true] {
        scope_cases(
            module,
            &[
                (true, "async () => await import.source('m')"),
                (true, "(() => import.defer('m',).then(f))()"),
                (true, "import.source('m').p++"),
                (true, "import.defer('m').p = 1"),
                (true, "new (import.source('m'))"),
                (true, "import.defer(('a', 'b'), {with:{type:'json'}},)"),
                (false, "import.source('m',)"),
                (false, "import.source('m', {})"),
                (false, "import.source(...a)"),
                (false, "import.defer('m', ...a)"),
                (false, "import.defer('m', {}, {})"),
                (false, "import.defer()"),
                (false, "import.source()"),
                (false, "typeof import.defer"),
                (false, "import.source?.('m')"),
                (false, "import.unknown('m')"),
                (false, r"import.s\u006furce('m')"),
                (false, "new import.defer('m').p"),
                (false, "new import.source('m')"),
                (false, "import.defer('m')++"),
                (false, "import.source('m') = 1"),
            ],
        );
    }
}

/// The surrounding grammar and line breaks determine which clauses and
/// declarations form a module item. Static imports are top-level only.
#[test]
fn module_items() {
    scope_cases(
        true,
        &[
            (
                true,
                "import 'a'\nimport b, * as ns from 'b'\nexport {}\nexport {default as d}\nfrom 'c'\nwith {}\nexport * as '' from 'd'",
            ),
            (true, "export default function () {}"),
            (true, "export default async function* () {}"),
            (true, "export default class {}"),
            (true, "export default async\nfunction f() {}"),
            (true, "export var a = 1;"),
            (false, "{import 'm'}"),
            (false, "function f() { export {} }"),
            (false, "import { 'name' } from 'm'"),
            (false, "import a, b from 'm'"),
            (false, "import *, {x} from 'm'"),
            (false, "import x from m"),
            (false, "import {}"),
            (false, "import {x y} from 'm'"),
            (false, "import 'm' with {a: true}"),
            (false, "const x = 1; export {'x'};"),
            (false, "const x = 1; export {'x' as y};"),
            (false, "const a = 1; export {a} with {type: 'json'}"),
            (false, "export *;"),
            (false, "export using x = resource;"),
            (false, "export await using x = resource;"),
            (false, "export async\nfunction f() {}"),
            (false, "export {x,,} from 'm'"),
            (false, "export * as 42 from 'm'"),
            (false, r"export {x as '\01'} from 'm'"),
            (false, r"import x fr\u006fm 'm'"),
        ],
    );
    scope_cases(false, &[(false, "export {};"), (false, "import 'm';")]);
}

/// Export names compare after decoding and must be well-formed Unicode.
/// Each attribute clause has a separate set of string keys.
#[test]
fn module_names() {
    scope_cases(
        true,
        &[
            (
                true,
                r"import {'\ud83d\udc08' as x} from '\ud800' with {'\ud800': '\udfff'}",
            ),
            (
                true,
                "import 'm' with {type:'json'}; export {x as type} from 'm' with {type:'json'}",
            ),
            (true, "export {x as Aa, x as BB, y as x} from 'm'"),
            (false, r"import {'\ud800' as x} from 'm'"),
            (false, r"export {'\udccc' as x} from 'm'"),
            (false, r"export * as '\ud800\ud800' from 'm'"),
            (false, r"export {x as '\ud801'} from 'm'"),
            (false, r"export {x as '\u{d800}'} from 'm'"),
            (false, r"export * as '\x78' from 'm'; export {x} from 'n'"),
            (
                false,
                r"export {a as '\u{1f408}', b as '\ud83d\udc08'} from 'm'",
            ),
            (false, r"export {x as '', y as ''} from 'm'"),
            (false, r"import 'm' with {ty\u0070e: 'x', 'type': 'y'}"),
            (false, r"export * from 'm' with {a:'x', '\u0061':'y'}"),
            (
                false,
                r"export default 0; export {a as 'def\u0061ult'} from 'm'",
            ),
        ],
    );
}

/// A probe chain wrapping around the name table must distinguish exports
/// and separate attribute clauses, while rejecting aliases within a clause.
#[test]
fn module_name_probe_wraps() {
    // With 31 nodes every name ending in 'z' starts in the same bucket.
    let prefix = "export {z,az,bz,cz,dz,ez,fz,gz,hz,iz} from 'm' \
                  with {z:'0',az:'1',bz:'2',cz:'3'};\
                  import 'n' with {z:'4',az:'5',bz:'6',";
    let valid = format!(r"{prefix}'\x63z':'7'}}");
    check_module_work(&valid);
    let duplicate = format!(r"{prefix}'\x62z':'7'}}");
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    assert!(matches!(
        run(parse(&host, &mut budget, &duplicate, true, false)),
        Err(ParseError::Syntax(at)) if at == prefix.len()
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    let tree = run(parse(&host, &mut budget, &valid, true, false)).unwrap();
    assert!(
        tree.nodes()
            .unwrap()
            .iter()
            .all(|node| node.scratch.is_none())
    );
}

/// At every work cutoff the parser releases its storage, including
/// entries for colliding export names and replaced function definitions.
#[test]
fn module_work() {
    check_module_work("export {Aa, BB} from 'm'");
    check_module_work(r"export function f(a){ function a(){} function \u0061(){} }");
}

fn check_module_work(source: &str) {
    let host = Storage::default();
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    run(parse(&host, &mut budget, source, true, false)).unwrap();
    let work = budget.used(Resource::ParseWork);
    for limit in 0..work {
        policy.set(Resource::ParseWork, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        assert!(matches!(
            run(parse(&host, &mut budget, source, true, false)),
            Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    policy.set(Resource::ParseWork, Limit::Finite(work));
    run(parse(&host, &mut Budget::new(&policy), source, true, false)).unwrap();
    host.cancelled.store(true, Relaxed);
    assert!(matches!(
        run(parse(
            &host,
            &mut Budget::new(&Policy::permissive()),
            source,
            true,
            false
        )),
        Err(ParseError::Fault(Fault::Cancelled))
    ));
}

/// Parser work and live memory have independent inclusive
/// limits. Exhaustion is a terminal fault even under an otherwise open policy.
#[test]
fn boundaries() {
    let host = Storage::default();
    let source = "1 + 2 * 3;";
    let mut baseline = Budget::new(&Policy::permissive());
    run(parse(&host, &mut baseline, source, false, false)).unwrap();
    for (resource, bound) in [
        (Resource::ParseWork, baseline.used(Resource::ParseWork)),
        (
            Resource::MemoryBytes,
            8 * (size_of::<Node>() + size_of::<ParseFrame>()),
        ),
    ] {
        for max in [0, bound - 1, bound] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(max));
            let mut budget = Budget::new(&policy);
            let result = run(parse(&host, &mut budget, source, false, false));
            if max == bound {
                result.unwrap();
            } else {
                assert!(
                    matches!(result,Err(ParseError::Fault(Fault::Exhausted(r))) if r==resource)
                );
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// The constructor takes its member as callee and completes before the
/// optional chain starts. A chain includes all following calls and selectors.
#[test]
fn member_precedence() {
    let source = r"new root.\u0063tor(x,...y,).member?.[k]?.(f).e()";
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
    let nodes = tree.nodes().unwrap();
    assert!(nodes.iter().map(|node| node.kind).eq([
        Kind::Identifier,
        Kind::PropertyName,
        Kind::Member,
        Kind::Identifier,
        Kind::Identifier,
        Kind::Spread,
        Kind::New,
        Kind::PropertyName,
        Kind::Member,
        Kind::Identifier,
        Kind::OptionalMember,
        Kind::Identifier,
        Kind::OptionalCall,
        Kind::PropertyName,
        Kind::Member,
        Kind::Call,
        Kind::Chain,
        Kind::ExpressionStatement,
        Kind::Script,
    ]));
    assert!(nodes[6].trailing_comma);
    assert_eq!(nodes[6].first_child.unwrap().index(), 2);
    assert_eq!(nodes[10].token.text(source), Some("["));
    assert_eq!(nodes[16].span.text(source), Some(source));
}

/// Template tails must restore their lexical goal even after expression
/// lookahead. A tag permits malformed escapes in every component.
#[test]
fn nested_templates() {
    let source = r"tag`\u${n++, inner`λ${({v:1}).v}`}\x${s?.t}\8`";
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, false, true)).unwrap();
    let parts: Vec<_> = tree
        .nodes()
        .unwrap()
        .iter()
        .filter(|n| n.kind == Kind::TemplatePart)
        .map(|n| n.token.text(source).unwrap())
        .collect();
    assert_eq!(parts, [r"`\u${", "`λ${", "}`", r"}\x${", r"}\8`"]);
}

/// Calls and optional chains cannot serve directly as constructor heads.
/// Grouping resets this restriction and permits a chain result to tag a template.
#[test]
fn member_grammar() {
    let host = Storage::default();
    for src in [
        "new new F()()",
        "new (f?.ctor)()",
        "new f()?.m()",
        "(f?.m)`x`",
        "f[obj.x, f()].while",
        "import(spec,)",
        "import(spec, options,).then(f)",
        "new (import(spec))()",
        "(function(){ new.target; })",
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, src, false, false)).unwrap_or_else(|e| panic!("{src}: {e}"));
    }
    let mut budget = Budget::new(&Policy::default());
    run(parse(&host, &mut budget, "import.meta.url", true, false)).unwrap();
    for src in [
        "new import(x)",
        "new f?.ctor()",
        "new +f()",
        "new ++f",
        r"new.\u0074arget",
        "import.meta",
        "import()",
        "import(x,y,z)",
        "import(...x)",
        "import(x,...y)",
        "super",
        "super?.x",
        "super.#x",
        "new super()",
        "x?.`broken`",
        "x?.y\n`broken`",
        r"`\u`",
        r"`${x}\x${y}`",
        r"`${x}\8`",
        "`${}`",
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(
            matches!(
                run(parse(&host, &mut budget, src, false, false)),
                Err(ParseError::Syntax(_))
            ),
            "{src}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Only a non-computed colon property of a literal can set the prototype.
#[test]
fn prototype_setter() {
    let source = r"({'\x5f_proto__': x, ['__proto__']: y, __proto__}); ({__proto__: x} = o)";
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
    let mut setters = tree
        .nodes()
        .unwrap()
        .iter()
        .filter(|node| node.kind == Kind::PrototypeSetter);
    assert_eq!(
        setters.next().unwrap().span.text(source),
        Some(r"'\x5f_proto__': x")
    );
    assert!(setters.next().is_none());
}

/// Only the targets of a binding or assignment are reclassified. Computed
/// keys and default expressions keep their ordinary expression semantics.
#[test]
fn nested_patterns() {
    let host = Storage::default();
    for (source, object, array, identifier) in [
        (
            "({[k]: [, {x = [0]}, ...[y]], ...z}) => 0",
            Kind::ObjectBinding,
            Kind::ArrayBinding,
            Kind::BindingIdentifier,
        ),
        (
            "({[k]: [, {x = [0]}, ...[y]], ...z} = input)",
            Kind::ObjectPattern,
            Kind::ArrayPattern,
            Kind::Identifier,
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
        let nodes = tree.nodes().unwrap();
        for (kind, count) in [
            (object, 2),
            (array, 2),
            (Kind::Rest, 2),
            (Kind::Hole, 1),
            (Kind::Array, 1),
            (Kind::DefaultValue, 1),
        ] {
            assert_eq!(nodes.iter().filter(|node| node.kind == kind).count(), count);
        }
        for (name, kind) in [
            ("k", Kind::Identifier),
            ("x", identifier),
            ("y", identifier),
            ("z", identifier),
        ] {
            assert!(
                nodes
                    .iter()
                    .any(|node| node.token.text(source) == Some(name) && node.kind == kind)
            );
        }
    }
}

/// A cover grammar is checked according to its final role. Parentheses
/// preserve simple references but cannot hide an invalid target.
#[test]
fn cover_grammar_errors() {
    let host = Storage::default();
    for source in [
        r"({__proto__: x, '\x5f_proto__': y} = o)",
        "({['__proto__']: x, __proto__: y, __proto__, get __proto__(){}, async *[k](){}})",
        "[, ...xs, , y,]",
        "({x: ((y)) = 0, ...o.z} = rhs)",
        "(a?.b).c = 1",
        "({get, async: x, set(){}})",
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(
            run(parse(&host, &mut budget, source, false, true)).is_ok(),
            "{source}"
        );
    }
    for source in [
        r"({__proto__: x, '\x5f_proto__': y})",
        r"({\u005f_proto__: x, __proto__: y})",
        "({m(){}} = o)",
        "({...{x}} = o)",
        "({...o.x}) => 0",
        "([(x)]) => 0",
        "([x]) = a",
        "[x] += a",
        "a?.b.c = 1",
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(
            matches!(
                run(parse(&host, &mut budget, source, false, true)),
                Err(ParseError::Syntax(_))
            ),
            "{source}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Cover expressions reject initialized names in nested expressions.
/// A bare contextual loop head is rejected at the separator.
#[test]
fn typed_early_errors() {
    let host = Storage::default();
    for (source, offset, cause) in [
        ("for (async of list);", 11, GrammarSyntax::AsyncForOf),
        ("({x = 1})", 2, GrammarSyntax::ShorthandInitializer),
        (
            "({x = {y = 1}} = o)",
            7,
            GrammarSyntax::ShorthandInitializer,
        ),
        (
            "({[{x = 1}]: y} = o)",
            4,
            GrammarSyntax::ShorthandInitializer,
        ),
    ] {
        for strict in [false, true] {
            let mut budget = Budget::new(&Policy::default());
            let error = run(parse(&host, &mut budget, source, false, strict))
                .err()
                .unwrap();
            assert!(
                matches!(error, ParseError::Grammar { offset: actual, cause: reason }
                    if actual == offset && reason == cause),
                "{source:?} {error:?}"
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Pattern errors identify the actual rejected form. Escaped keywords
/// retain their byte range without storing the source in the error.
#[test]
fn pattern_errors() {
    let host = Storage::default();
    for (source, offset, cause) in [
        ("[...x,] = a", 1, GrammarSyntax::ArrayRestComma),
        ("[...x, y] = a", 1, GrammarSyntax::ArrayRestComma),
        ("[...x = y] = a", 4, GrammarSyntax::ArrayRestInitializer),
        ("[x()] = a", 1, GrammarSyntax::InvalidPatternTarget),
        (
            "(arguments)++",
            1,
            GrammarSyntax::StrictArguments {
                shorthand_initializer: false,
            },
        ),
        (
            r"({x: \u0065val} = o)",
            5,
            GrammarSyntax::StrictEval {
                shorthand_initializer: false,
            },
        ),
        (
            r"var \u{00000000000069}nstanceof;",
            4,
            GrammarSyntax::EscapedKeyword { bytes: 27 },
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let error = run(parse(&host, &mut budget, source, false, true))
            .err()
            .unwrap();
        assert!(
            matches!(error, ParseError::Grammar {offset: actual, cause: reason}
            if actual == offset && reason == cause),
            "{source} {error:?}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// A well-formed yield operand cannot make yield an assignment target.
/// Nested and delegated yield remain invalid after checking the operand.
#[test]
fn yield_is_not_a_target() {
    for source in [
        "function* f() { [yield] = [] }",
        "function* f() { [yield {ok}] = [] }",
        "function* f() { [yield* [ok]] = [] }",
        "function* f() { [yield ({ok = 1} = {})] = [] }",
        "function* f() { [[yield [1]]] = [] }",
    ] {
        for policy in [Policy::default(), Policy::permissive()] {
            let host = Storage::default();
            let mut budget = Budget::new(&policy);
            let error = run(parse(&host, &mut budget, source, false, true))
                .err()
                .unwrap();
            assert!(
                matches!(error, ParseError::Grammar {offset, cause: GrammarSyntax::InvalidPatternTarget } if Some(offset) == source.find("yield")),
                "{source:?} {error:?}"
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Class syntax retains the order, kind and source of each element for lowering.
#[test]
fn class_elements() {
    let source = "(class C extends base() { constructor() {} static f = () => #x in this; \
                  #x; async *[key]() {} static {} })";
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
    let nodes = tree.nodes().unwrap();
    let body = nodes
        .iter()
        .find(|node| node.kind == Kind::ClassBody)
        .unwrap();
    let mut next = body.first_child;
    for (kind, text) in [
        (Kind::Constructor, "constructor() {}"),
        (Kind::Static, "static f = () => #x in this;"),
        (Kind::Field, "#x;"),
        (Kind::Method, "async *[key]() {}"),
        (Kind::StaticBlock, "static {}"),
    ] {
        let node = &nodes[next.unwrap().index()];
        assert_eq!(node.kind, kind);
        assert_eq!(node.span.text(source), Some(text));
        assert!(node.strict);
        next = node.next;
    }
    assert!(next.is_none());
    assert!(!nodes.last().unwrap().strict);
}

/// Class fields and methods may be named "accessor". A second name
/// needs a separator. Decorator prefixes are outside the language grammar.
#[test]
fn ordinary_class_member_names() {
    for module in [false, true] {
        scope_cases(
            module,
            &[
                (true, "class C { accessor; static accessor() {} }"),
                (true, r"class C { acc\u0065ssor = 5; }"),
                (true, "class C { accessor\r\nx = 5; }"),
                (true, "class C { static accessor/*\n*/#x }"),
                (false, "class C { accessor x; }"),
                (false, "class C { static accessor #x = 5; }"),
                (false, "@d class C {}"),
                (false, "class C { @d f() {} }"),
                (false, "const C = @d class {}"),
            ],
        );
    }
    scope_cases(
        true,
        &[
            (false, "@d export class C {}"),
            (false, "export default @d class {}"),
        ],
    );
}

/// Private names allow forward and outer references, and only a matched
/// getter/setter pair may declare the same name twice.
#[test]
fn class_private_names() {
    let host = Storage::default();
    for source in [
        r"(class { m(o) { o?.#x; #\u0078 in o; } #x; })",
        "(class { get #x() {} set #x(v) {} })",
        "(class { static set #p(v) {} static get #p() {} })",
        "(class { #x; C = class extends this.#x { #x; y = this.#x } })",
        "(class { #x; C = class { [obj.#x]() {} } })",
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for source in [
        "(class { get #x() {} static set #x(v) {} })",
        "(class { get #x() {} set #x(v) {} get #x() {} })",
        "(class { get #x() {} set #x(v) {} set #x(v) {} })",
        "(class { #x; set #x(v) {} })",
        "(class extends obj.#x { #x })",
        "(class { C = class { #x }; f(o) { #x in o } })",
        "(class { #x }); obj.#x;",
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(
            matches!(
                run(parse(&host, &mut budget, source, false, false)),
                Err(ParseError::Syntax(_))
            ),
            "{source}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Anonymous declarations require a default export. Class syntax is strict
/// even in a sloppy script, and escaped reserved private names are rejected.
#[test]
fn class_declaration_forms() {
    let host = Storage::default();
    for (source, module, kind) in [
        ("class C {;static #x\n #y}", false, Kind::ClassDeclaration),
        ("export default class {}", true, Kind::ClassDeclaration),
        ("(class {})", false, Kind::ClassExpression),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, source, module, false)).unwrap();
        let nodes = tree.nodes().unwrap();
        let class = nodes.iter().position(|node| node.kind == kind).unwrap();
        assert!(nodes[..=class].iter().all(|node| node.strict));
    }
    for (source, offset) in [("class {}", 6), (r"class C {#\u0063onstructor}", 9)] {
        let mut budget = Budget::new(&Policy::default());
        assert!(matches!(
            run(parse(&host, &mut budget, source, false, false)),
            Err(ParseError::Syntax(at)) if at == offset
        ));
    }
}

/// A class with thousands of distinct private declarations fits the default
/// work budget. A final escaped duplicate is still rejected.
#[test]
fn many_private_names() {
    let host = Storage::default();
    let mut source = String::from("class C { m(x) { return #φ8191 in x; }");
    for index in 0..8192 {
        write!(source, "#φ{index};").unwrap();
    }
    source.push('}');
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, &source, false, false)).unwrap();
    assert!(
        tree.nodes()
            .unwrap()
            .iter()
            .all(|node| node.scratch.is_none())
    );
    let work = budget.used(Resource::ParseWork);
    let mut policy = Policy::permissive();
    policy.set(Resource::ParseWork, Limit::Finite(work));
    run(parse(
        &host,
        &mut Budget::new(&policy),
        &source,
        false,
        false,
    ))
    .unwrap();
    policy.set(Resource::ParseWork, Limit::Finite(work - 1));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        run(parse(&host, &mut limited, &source, false, false)),
        Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
    ));
    assert_eq!(limited.used(Resource::MemoryBytes), 0);
    source.pop();
    source.push_str(r"static #\u03c68191; }");
    let mut budget = Budget::new(&Policy::default());
    assert!(matches!(
        run(parse(&host, &mut budget, &source, false, false)),
        Err(ParseError::Syntax(_))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Fields use automatic semicolon insertion. Only non-computed names
/// participate in constructor and prototype early errors.
#[test]
fn class_names_and_initializers() {
    let host = Storage::default();
    for source in [
        "(class {a})",
        "(class {a=0})",
        "(class { static\nx\nasync\nm() {} })",
        "(class { constructor(){} ['constructor'](){} static ['prototype'] })",
        "(class { static constructor(){} static constructor(){} })",
        "(class extends (a + b) {})",
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for source in [
        "(class { get\nx; })",
        "(class { a b })",
        "(class extends a + b {})",
        "(class { *constructor(){} })",
        r"(class { 'construc\x74or'(){} constructor(){} })",
        r"(class { static \u0070rototype(){} })",
        "(class { static constructor = 0 })",
        "(class { [a, b] = 0 })",
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(
            matches!(
                run(parse(&host, &mut budget, source, false, false)),
                Err(ParseError::Syntax(_))
            ),
            "{source}"
        );
    }
}

/// A directive makes the function header and earlier literals strict without
/// leaking strictness into the enclosing script or nested sibling functions.
#[test]
fn strictness() {
    let host = Storage::default();
    let source = r#"function f(x) { "other"; "use strict"; } function g(y) { "\8"; }"#;
    let tree = run(parse(
        &host,
        &mut Budget::new(&Policy::default()),
        source,
        false,
        false,
    ))
    .unwrap();
    for node in tree.nodes().unwrap() {
        assert_eq!(
            node.strict,
            usize::try_from(node.span.end).unwrap() <= source.find(" function g").unwrap(),
            "{node:?}"
        );
    }
    for source in [
        r#""\1"; "use strict";"#,
        r#"function f() { "\8"; "use strict"; }"#,
        r#"() => { "\9"; "use strict"; }"#,
        r#"class C { [010]() {} }"#,
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        assert!(
            matches!(
                run(parse(&host, &mut budget, source, false, false)),
                Err(ParseError::Syntax(_))
            ),
            "{source}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    for source in [r#"("use strict"); "\8";"#, r#""use\x20strict"; "\9";"#] {
        run(parse(
            &host,
            &mut Budget::new(&Policy::default()),
            source,
            false,
            false,
        ))
        .unwrap();
    }
}

/// A regular expression literal has to satisfy the pattern grammar even in dead code.
#[test]
fn regexp_early_errors() {
    let host = Storage::default();
    for (source, expected) in [
        ("if (false) /(/;", RegExpSyntax::Pattern),
        ("function unused(){ /a/gg; }", RegExpSyntax::Pattern),
        ("0 && /?/;", RegExpSyntax::AtomCharacter),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let result = run(parse(&host, &mut budget, source, false, false));
        assert!(
            matches!(result, Err(ParseError::RegExp { offset, cause })
                if Some(offset) == source.find('/') && cause == expected),
            "{source}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    let source = "const f = x => x / 2; if (f) /a/g; /b/u;";
    let tree = run(parse(
        &host,
        &mut Budget::new(&Policy::default()),
        source,
        false,
        false,
    ))
    .unwrap();
    let literals = tree
        .nodes()
        .unwrap()
        .iter()
        .filter(|node| node.kind == Kind::RegExp);
    assert!(
        literals
            .map(|node| node.token.text(source))
            .eq([Some("/a/g"), Some("/b/u")])
    );
}

/// An explicit use strict directive requires a simple parameter list, even
/// when the function already inherited strictness from an enclosing body.
#[test]
fn parameter_directives() {
    scope_cases(
        false,
        &[
            (true, "'use strict'; function f(x = 42) {}"),
            (true, "function f(x, y,) { 'first'; 'use strict'; }"),
            (true, "function f(x = 1) { ('use strict'); 'use strict'; }"),
            (true, r"function f(x = 1) { 'use\x20strict' }"),
            (true, "async function* f({x}, ...[y]) {}"),
            (true, "({set p(value = 1) {}, get p() {}, m(x,) {}})"),
            (true, "class C { m([x]) {} }"),
            (false, "function f(a, b = 1) { 'first'; 'use strict' }"),
            (false, "function* f(...x) { 'use strict' }"),
            (false, "(async function ([x]) { 'use strict'; })"),
            (false, "(x = 0) => { 'use strict' }"),
            (false, "class C { set x({y}) { 'use strict' } }"),
            (false, "({set x(a,) {}})"),
            (false, "({set x() {}})"),
            (false, "({set x(...a) {}})"),
            (false, "({get x(a) {}})"),
            (false, "function f(...a,) {}"),
            (false, "function f(...a = 1) {}"),
        ],
    );
}
