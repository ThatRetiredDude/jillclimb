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
    clear_strict: bool,
    fail_at: usize,
    alternate: Option<(Vec<Node>, Arc<AtomicBool>)>,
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
        let inline = if count == 1 && delta.is_none() {
            data.pop()
        } else {
            None
        };
        Ok(Views {
            data,
            inline,
            count,
            delta,
            checked: false,
            rewrite: None,
            alternate: None,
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
        let mut nodes = self.syntax(slots).await?;
        if let Some((alternate, switch)) = &self.alternate {
            let mut other = alternate.clone();
            other.resize(slots, Node::default());
            nodes.alternate = Some((other, Arc::clone(switch)));
        }
        if self.clear_strict {
            nodes.rewrite = Some(|nodes| {
                for node in nodes {
                    node.strict = false;
                }
            });
        }
        Ok(nodes)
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
    inline: Option<T>,
    data: Vec<T>,
    count: usize,
    delta: Option<Arc<AtomicIsize>>,
    checked: bool,
    rewrite: Option<fn(&mut [T])>,
    alternate: Option<(Vec<T>, Arc<AtomicBool>)>,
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
        if let Some((other, switch)) = &self.alternate
            && switch.load(Relaxed)
        {
            return other;
        }
        if let Some(item) = &self.inline {
            return std::slice::from_ref(item);
        }
        &self.data[..self.length()]
    }
}

impl<T> AsMut<[T]> for Views<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let length = self.length();
        if self.checked
            && let Some(rewrite) = self.rewrite
        {
            rewrite(&mut self.data);
        }
        self.checked = true;
        if let Some(item) = &mut self.inline {
            return std::slice::from_mut(item);
        }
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
        (include_str!("cases/identifier_contexts.js"), false, true),
        (include_str!("cases/identifier_contexts_2.js"), false, true),
        (
            include_str!("cases/identifier_contexts_3.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_4.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_5.raw.js"),
            false,
            true,
        ),
        (
            include_str!("cases/identifier_contexts_6.raw.js"),
            false,
            true,
        ),
        (
            include_str!("cases/identifier_contexts_7.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_8.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_9.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_10.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_11.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_12.raw.js"),
            false,
            false,
        ),
        (include_str!("cases/identifier_contexts_13.js"), false, true),
        (include_str!("cases/identifier_contexts_14.js"), false, true),
        (
            include_str!("cases/identifier_contexts_15.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_16.raw.js"),
            false,
            true,
        ),
        (
            include_str!("cases/identifier_contexts_16.raw.js"),
            true,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_17.raw.js"),
            true,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_18.raw.js"),
            false,
            true,
        ),
        (
            include_str!("cases/identifier_contexts_19.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_20.raw.js"),
            false,
            false,
        ),
        (
            include_str!("cases/identifier_contexts_21.raw.js"),
            false,
            false,
        ),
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
        include_str!("cases/lexical_contexts.raw.js"),
        include_str!("cases/lexical_contexts_2.raw.js"),
        include_str!("cases/lexical_contexts_3.raw.js"),
        include_str!("cases/lexical_contexts_4.js"),
        include_str!("cases/lexical_contexts_5.js"),
        include_str!("cases/lexical_contexts_6.js"),
        include_str!("cases/lexical_contexts_7.js"),
        include_str!("cases/lexical_contexts_8.js"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for source in [
        include_str!("cases/lexical_contexts_9.raw.js"),
        include_str!("cases/lexical_contexts_10.raw.js"),
        include_str!("cases/lexical_contexts_11.raw.js"),
        include_str!("cases/lexical_contexts_12.raw.js"),
        include_str!("cases/lexical_contexts_13.raw.js"),
        include_str!("cases/lexical_contexts_14.raw.js"),
        include_str!("cases/lexical_contexts_15.raw.js"),
        include_str!("cases/lexical_contexts_16.raw.js"),
        include_str!("cases/lexical_contexts_17.raw.js"),
        include_str!("cases/lexical_contexts_18.raw.js"),
        include_str!("cases/lexical_contexts_19.raw.js"),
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
        (
            include_str!("cases/eval_lexical_context.raw.js"),
            EvalScope::Global,
            false,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_2.raw.js"),
            EvalScope::Function,
            true,
            true,
        ),
        (
            include_str!("cases/eval_lexical_context_3.raw.js"),
            EvalScope::Function,
            false,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_4.raw.js"),
            EvalScope::Method,
            false,
            true,
        ),
        (
            include_str!("cases/eval_lexical_context_5.raw.js"),
            EvalScope::Method,
            true,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_6.raw.js"),
            EvalScope::DerivedConstructor,
            true,
            true,
        ),
        (
            include_str!("cases/eval_lexical_context_7.raw.js"),
            EvalScope::DerivedConstructor,
            true,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_3.raw.js"),
            EvalScope::Initializer,
            true,
            true,
        ),
        (
            include_str!("cases/eval_lexical_context_8.raw.js"),
            EvalScope::Initializer,
            true,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_9.js"),
            EvalScope::Initializer,
            true,
            true,
        ),
        (
            include_str!("cases/eval_lexical_context_10.raw.js"),
            EvalScope::Function,
            false,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_11.raw.js"),
            EvalScope::Method,
            false,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_12.raw.js"),
            EvalScope::Function,
            true,
            false,
        ),
        (
            include_str!("cases/eval_lexical_context_13.raw.js"),
            EvalScope::Function,
            false,
            true,
        ),
        (
            include_str!("cases/eval_lexical_context_13.raw.js"),
            EvalScope::Function,
            true,
            false,
        ),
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
    let source = include_str!("cases/captured_private_lookup.js");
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
    let source = include_str!("cases/private_lookup_and_regexp_share_the_grammar_budget.js");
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
    let source = include_str!("cases/arithmetic.raw.js");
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
    let source = include_str!("cases/statement_children.raw.js");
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
        include_str!("cases/statement_contexts.raw.js"),
        include_str!("cases/statement_contexts_2.raw.js"),
        include_str!("cases/statement_contexts_3.js"),
        include_str!("cases/statement_contexts_4.raw.js"),
        include_str!("cases/statement_contexts_5.js"),
        include_str!("cases/statement_contexts_6.js"),
        include_str!("cases/statement_contexts_7.js"),
        include_str!("cases/statement_contexts_8.js"),
        include_str!("cases/statement_contexts_9.js"),
        include_str!("cases/statement_contexts_10.raw.js"),
        include_str!("cases/statement_contexts_11.js"),
        include_str!("cases/statement_contexts_12.raw.js"),
        include_str!("cases/statement_contexts_13.js"),
        include_str!("cases/statement_contexts_14.raw.js"),
        include_str!("cases/statement_contexts_15.raw.js"),
        include_str!("cases/statement_contexts_16.js"),
        include_str!("cases/statement_contexts_17.js"),
        include_str!("cases/statement_contexts_18.js"),
        include_str!("cases/statement_contexts_19.js"),
        include_str!("cases/statement_contexts_20.js"),
        include_str!("cases/statement_contexts_21.js"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|error| panic!("{source:?}: {error}"));
    }
    for source in [
        include_str!("cases/statement_contexts_22.raw.js"),
        include_str!("cases/statement_contexts_23.raw.js"),
        include_str!("cases/statement_contexts_24.raw.js"),
        include_str!("cases/statement_contexts_25.raw.js"),
        include_str!("cases/statement_contexts_26.raw.js"),
        include_str!("cases/statement_contexts_27.raw.js"),
        include_str!("cases/statement_contexts_28.raw.js"),
        include_str!("cases/statement_contexts_29.raw.js"),
        include_str!("cases/statement_contexts_30.raw.js"),
        include_str!("cases/statement_contexts_31.raw.js"),
        include_str!("cases/statement_contexts_32.raw.js"),
        include_str!("cases/statement_contexts_33.raw.js"),
        include_str!("cases/statement_contexts_34.raw.js"),
        include_str!("cases/statement_contexts_35.raw.js"),
        include_str!("cases/statement_contexts_36.raw.js"),
        include_str!("cases/statement_contexts_37.raw.js"),
        include_str!("cases/statement_contexts_38.raw.js"),
        include_str!("cases/statement_contexts_39.raw.js"),
        include_str!("cases/statement_contexts_40.raw.js"),
        include_str!("cases/statement_contexts_41.raw.js"),
        include_str!("cases/statement_contexts_42.raw.js"),
        include_str!("cases/statement_contexts_43.raw.js"),
        include_str!("cases/statement_contexts_44.raw.js"),
        include_str!("cases/statement_contexts_45.raw.js"),
        include_str!("cases/statement_contexts_46.raw.js"),
        include_str!("cases/statement_contexts_47.raw.js"),
        include_str!("cases/statement_contexts_48.raw.js"),
        include_str!("cases/statement_contexts_49.raw.js"),
        include_str!("cases/statement_contexts_50.raw.js"),
        include_str!("cases/statement_contexts_51.raw.js"),
        include_str!("cases/statement_contexts_52.raw.js"),
        include_str!("cases/statement_contexts_53.raw.js"),
        include_str!("cases/statement_contexts_54.raw.js"),
        include_str!("cases/statement_contexts_55.raw.js"),
        include_str!("cases/statement_contexts_56.raw.js"),
        include_str!("cases/statement_contexts_57.raw.js"),
        include_str!("cases/statement_contexts_58.raw.js"),
        include_str!("cases/statement_contexts_59.raw.js"),
        include_str!("cases/statement_contexts_60.raw.js"),
        include_str!("cases/statement_contexts_61.raw.js"),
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
    let source = format!(
        include_str!("cases/nesting.js.in"),
        "(".repeat(n),
        ")".repeat(n)
    );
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
        (include_str!("cases/operators.js"), "a b c d || += ="),
        (include_str!("cases/operators_2.js"), "a ++ b -- c - ** **"),
        (include_str!("cases/operators_3.js"), "a b c = d e f ? ?"),
        (include_str!("cases/operators_4.js"), "a b ?? c d && ||"),
        (include_str!("cases/operators_5.js"), "a b - c - d e / <<"),
        (include_str!("cases/operators_6.js"), "a - b - **"),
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
        (include_str!("cases/yield_in_loop_head.raw.js"), true),
        (include_str!("cases/yield_in_loop_head_2.raw.js"), true),
        (include_str!("cases/yield_in_loop_head_3.raw.js"), false),
    ] {
        let source = format!(include_str!("cases/yield_in_loop_head.js.in"), head = head);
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
            include_str!("cases/arrow_cover.js"),
            Kind::Call,
            Kind::Assignment,
            Kind::Spread,
        ),
        (
            include_str!("cases/arrow_cover_2.raw.js"),
            Kind::AsyncArrow,
            Kind::DefaultValue,
            Kind::Rest,
        ),
        (
            include_str!("cases/arrow_cover_3.raw.js"),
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
        include_str!("cases/restricted_expressions.raw.js"),
        include_str!("cases/restricted_expressions_2.raw.js"),
        include_str!("cases/restricted_expressions_3.raw.js"),
        include_str!("cases/restricted_expressions_4.raw.js"),
        include_str!("cases/restricted_expressions_5.raw.js"),
        include_str!("cases/restricted_expressions_6.raw.js"),
        include_str!("cases/restricted_expressions_7.raw.js"),
        include_str!("cases/restricted_expressions_8.raw.js"),
        include_str!("cases/restricted_expressions_9.raw.js"),
        include_str!("cases/restricted_expressions_10.raw.js"),
        include_str!("cases/restricted_expressions_11.raw.js"),
        include_str!("cases/restricted_expressions_12.raw.js"),
        include_str!("cases/restricted_expressions_13.raw.js"),
        include_str!("cases/restricted_expressions_14.raw.js"),
        include_str!("cases/restricted_expressions_15.raw.js"),
        include_str!("cases/restricted_expressions_16.raw.js"),
        include_str!("cases/restricted_expressions_17.raw.js"),
        include_str!("cases/restricted_expressions_18.raw.js"),
        include_str!("cases/restricted_expressions_19.raw.js"),
        include_str!("cases/restricted_expressions_20.raw.js"),
        include_str!("cases/restricted_expressions_21.raw.js"),
        include_str!("cases/restricted_expressions_22.raw.js"),
        include_str!("cases/restricted_expressions_23.raw.js"),
        include_str!("cases/restricted_expressions_24.raw.js"),
        include_str!("cases/restricted_expressions_25.raw.js"),
        include_str!("cases/restricted_expressions_26.raw.js"),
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
    let source = include_str!("cases/exact_growth.raw.js");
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
    let source = include_str!("cases/storage_failures.raw.js");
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
    let source = include_str!("cases/changed_views.raw.js");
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
    let source = include_str!("cases/changed_nodes_during_private_resolution.raw.js");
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

/// Moving a tree with inline nodes preserves the view and its charge.
#[test]
fn move_inline_tree() {
    let mut budget = Budget::new(&Policy::permissive());
    let tree = run(parse(
        &Storage::default(),
        &mut budget,
        include_str!("cases/move_inline_tree.js"),
        false,
        false,
    ))
    .unwrap();
    let moved = Box::new(tree);
    assert_eq!(moved.nodes().unwrap()[0].kind, Kind::Script);
    assert_eq!(budget.used(Resource::MemoryBytes), size_of::<Node>());
}

/// A resolver must not publish another equally long script in place of
/// the nodes on which private-name and scope checks actually ran.
#[test]
fn substituted_nodes_during_private_resolution() {
    let policy = Policy::permissive();
    let other = run(parse(
        &Storage::default(),
        &mut Budget::new(&policy),
        include_str!("cases/substituted_nodes_during_private_resolution.raw.js"),
        false,
        true,
    ))
    .unwrap();
    let switch = Arc::new(AtomicBool::new(false));
    let host = Storage {
        alternate: Some((other.nodes().unwrap().to_vec(), Arc::clone(&switch))),
        ..Storage::default()
    };
    let mut budget = Budget::new(&policy);
    for swap in [true, false] {
        switch.store(false, Relaxed);
        let result = run(parse_eval(
            &host,
            &mut budget,
            include_str!("cases/changed_nodes_during_private_resolution.raw.js"),
            true,
            EvalScope::Method,
            |_, name| {
                assert_eq!(name, "#p");
                switch.store(swap, Relaxed);
                Ok(true)
            },
        ));
        if swap {
            assert!(matches!(result, Err(ParseError::Fault(Fault::Capacity))));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        } else {
            let tree = result.unwrap();
            assert_eq!(budget.used(Resource::MemoryBytes), tree.storage_bytes());
            assert_eq!(tree.nodes().unwrap().len(), other.nodes().unwrap().len());
            // A later switch before lowering must also fail without losing
            // the charge or preventing a retry on the original storage.
            switch.store(true, Relaxed);
            assert!(tree.nodes().is_none());
            switch.store(false, Relaxed);
            assert_ne!(tree.nodes().unwrap(), other.nodes().unwrap());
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
        let tree = run(parse(
            &host,
            &mut budget,
            include_str!("cases/tree_charge.raw.js"),
            false,
            false,
        ))
        .unwrap();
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
            (false, include_str!("cases/script_declarations.raw.js")),
            (false, include_str!("cases/script_declarations_2.raw.js")),
            (true, include_str!("cases/script_declarations_3.js")),
            (false, include_str!("cases/script_declarations_4.raw.js")),
            (true, include_str!("cases/script_declarations_5.js")),
            (false, include_str!("cases/script_declarations_6.raw.js")),
            (false, include_str!("cases/script_declarations_7.raw.js")),
            (false, include_str!("cases/script_declarations_8.raw.js")),
            (true, include_str!("cases/script_declarations_9.js")),
            (true, include_str!("cases/script_declarations_10.js")),
            (true, include_str!("cases/script_declarations_11.js")),
            (false, include_str!("cases/script_declarations_12.raw.js")),
            (false, include_str!("cases/script_declarations_13.raw.js")),
            (false, include_str!("cases/script_declarations_14.raw.js")),
            (true, include_str!("cases/script_declarations_15.js")),
            (true, include_str!("cases/script_declarations_16.js")),
            (false, include_str!("cases/script_declarations_17.raw.js")),
            (false, include_str!("cases/script_declarations_18.raw.js")),
            (true, include_str!("cases/script_declarations_19.raw.js")),
            (true, include_str!("cases/script_declarations_20.js")),
            (true, include_str!("cases/script_declarations_21.js")),
            (false, include_str!("cases/script_declarations_22.raw.js")),
            (true, include_str!("cases/script_declarations_23.js")),
            (true, include_str!("cases/script_declarations_24.js")),
            (true, include_str!("cases/script_declarations_25.js")),
            (true, include_str!("cases/script_declarations_26.js")),
            (false, include_str!("cases/script_declarations_27.raw.js")),
            (false, include_str!("cases/script_declarations_28.raw.js")),
            (false, include_str!("cases/script_declarations_29.raw.js")),
            (false, include_str!("cases/script_declarations_30.raw.js")),
            (false, include_str!("cases/script_declarations_31.raw.js")),
            (true, include_str!("cases/script_declarations_32.js")),
            (false, include_str!("cases/script_declarations_33.raw.js")),
            (true, include_str!("cases/script_declarations_34.js")),
            (false, include_str!("cases/script_declarations_35.raw.js")),
            (true, include_str!("cases/script_declarations_36.js")),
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
        (
            include_str!("cases/block_function_bindings.js"),
            &[None][..],
        ),
        (
            include_str!("cases/block_function_bindings_2.js"),
            &[GlobalVar],
        ),
        (include_str!("cases/block_function_bindings_3.js"), &[None]),
        (
            include_str!("cases/block_function_bindings_4.raw.js"),
            &[ExistingVar],
        ),
        (
            include_str!("cases/block_function_bindings_5.raw.js"),
            &[ExistingVar],
        ),
        (
            include_str!("cases/block_function_bindings_6.js"),
            &[GlobalVar, None],
        ),
        (include_str!("cases/block_function_bindings_7.js"), &[None]),
        (include_str!("cases/block_function_bindings_8.js"), &[None]),
        (
            include_str!("cases/block_function_bindings_9.js"),
            &[GlobalVar],
        ),
        (
            include_str!("cases/block_function_bindings_10.js"),
            &[GlobalVar, None],
        ),
        (
            include_str!("cases/block_function_bindings_11.js"),
            &[GlobalVar, RepeatedVar],
        ),
        (
            include_str!("cases/block_function_bindings_12.js"),
            &[None, RepeatedFunction],
        ),
        (
            include_str!("cases/block_function_bindings_13.js"),
            &[GlobalVar],
        ),
        (
            include_str!("cases/block_function_bindings_14.js"),
            &[GlobalVar],
        ),
        (include_str!("cases/block_function_bindings_15.js"), &[None]),
        (include_str!("cases/block_function_bindings_16.js"), &[None]),
        (
            include_str!("cases/block_function_bindings_17.js"),
            &[GlobalVar, GlobalVar],
        ),
        (
            include_str!("cases/block_function_bindings_18.raw.js"),
            &[GlobalVar, GlobalVar],
        ),
        (
            include_str!("cases/block_function_bindings_19.raw.js"),
            &[BodyVar, None],
        ),
        (
            include_str!("cases/block_function_bindings_20.js"),
            &[None, None],
        ),
        (
            include_str!("cases/block_function_bindings_21.js"),
            &[BodyVar, None],
        ),
        (
            include_str!("cases/block_function_bindings_22.raw.js"),
            &[None, None],
        ),
        (
            include_str!("cases/block_function_bindings_23.raw.js"),
            &[BodyVar],
        ),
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
            include_str!("cases/hoisted_function_bindings.raw.js"),
            &[Overridden, None, None][..],
        ),
        (
            include_str!("cases/hoisted_function_bindings_2.js"),
            &[Overridden, Overridden, Overridden, None],
        ),
        (
            include_str!("cases/hoisted_function_bindings_3.js"),
            &[Overridden, ExistingVar, None],
        ),
        (
            include_str!("cases/hoisted_function_bindings_4.js"),
            &[None, None, None],
        ),
        (
            include_str!("cases/hoisted_function_bindings_5.raw.js"),
            &[Overridden, None, None, None],
        ),
        (
            include_str!("cases/hoisted_function_bindings_6.js"),
            &[Overridden, BodyVar, None, None],
        ),
        (
            include_str!("cases/hoisted_function_bindings_7.raw.js"),
            &[Overridden, None, None],
        ),
        (
            include_str!("cases/hoisted_function_bindings_8.js"),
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
            (
                false,
                include_str!("cases/hoisted_function_bindings_9.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_10.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_11.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_12.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_13.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_14.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_15.raw.js"),
            ),
            (
                false,
                include_str!("cases/hoisted_function_bindings_16.raw.js"),
            ),
        ],
    );
    scope_cases(
        true,
        &[(
            false,
            include_str!("cases/hoisted_function_bindings_17.raw.js"),
        )],
    );
}

/// Local exports may refer to hoisted vars or imports. Re-exports do
/// not require local bindings and module functions are lexical.
#[test]
fn module_declarations() {
    scope_cases(
        true,
        &[
            (true, include_str!("cases/module_declarations.js")),
            (true, include_str!("cases/module_declarations_2.js")),
            (true, include_str!("cases/module_declarations_3.js")),
            (true, include_str!("cases/module_declarations_4.js")),
            (false, include_str!("cases/module_declarations_5.raw.js")),
            (false, include_str!("cases/module_declarations_6.raw.js")),
            (false, include_str!("cases/module_declarations_7.raw.js")),
            (false, include_str!("cases/module_declarations_8.raw.js")),
            (false, include_str!("cases/module_declarations_9.raw.js")),
            (false, include_str!("cases/module_declarations_10.raw.js")),
            (true, include_str!("cases/module_declarations_11.js")),
            (true, include_str!("cases/module_declarations_12.js")),
            (false, include_str!("cases/module_declarations_13.raw.js")),
            (false, include_str!("cases/module_declarations_14.raw.js")),
            (false, include_str!("cases/module_declarations_15.raw.js")),
            (false, include_str!("cases/module_declarations_16.raw.js")),
            (false, include_str!("cases/module_declarations_17.raw.js")),
        ],
    );
}

/// Default and named bindings, arbitrary module names and attributes keep
/// distinct source spans, even for shorthand specifiers.
#[test]
fn import_entries() {
    let source = include_str!("cases/import_entries.raw.js");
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
        (include_str!("cases/import_phases.js"), Kind::Import),
        (include_str!("cases/import_phases_2.js"), Kind::Import),
        (include_str!("cases/import_phases_3.js"), Kind::Import),
        (include_str!("cases/import_phases_4.js"), Kind::SourceImport),
        (include_str!("cases/import_phases_5.js"), Kind::SourceImport),
        (
            include_str!("cases/import_phases_6.js"),
            Kind::DeferredImport,
        ),
        (include_str!("cases/import_phases_7.js"), Kind::ImportCall),
        (
            include_str!("cases/import_phases_8.raw.js"),
            Kind::SourceImportCall,
        ),
        (
            include_str!("cases/import_phases_9.raw.js"),
            Kind::DeferredImportCall,
        ),
        (
            include_str!("cases/import_phases_10.raw.js"),
            Kind::ImportMeta,
        ),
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
            (true, include_str!("cases/import_phases_11.js")),
            (true, include_str!("cases/import_phases_12.js")),
            (true, include_str!("cases/import_phases_13.js")),
            (false, include_str!("cases/import_phases_14.raw.js")),
            (false, include_str!("cases/import_phases_15.raw.js")),
            (false, include_str!("cases/import_phases_16.raw.js")),
            (false, include_str!("cases/import_phases_17.raw.js")),
            (false, include_str!("cases/import_phases_18.raw.js")),
            (false, include_str!("cases/import_phases_19.raw.js")),
            (false, include_str!("cases/import_phases_20.raw.js")),
            (false, include_str!("cases/import_phases_21.raw.js")),
            (false, include_str!("cases/import_phases_22.raw.js")),
            (false, include_str!("cases/import_phases_23.raw.js")),
            (false, include_str!("cases/import_phases_24.raw.js")),
        ],
    );
    scope_cases(
        false,
        &[
            (false, include_str!("cases/import_phases_25.raw.js")),
            (false, include_str!("cases/import_phases_26.raw.js")),
            (false, include_str!("cases/import_phases_10.raw.js")),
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
                (true, include_str!("cases/phase_import_expressions.raw.js")),
                (
                    true,
                    include_str!("cases/phase_import_expressions_2.raw.js"),
                ),
                (true, include_str!("cases/phase_import_expressions_3.js")),
                (true, include_str!("cases/phase_import_expressions_4.js")),
                (
                    true,
                    include_str!("cases/phase_import_expressions_5.raw.js"),
                ),
                (
                    true,
                    include_str!("cases/phase_import_expressions_6.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_7.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_8.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_9.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_10.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_11.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_12.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_13.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_14.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_15.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_16.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_17.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_18.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_19.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_20.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/phase_import_expressions_21.raw.js"),
                ),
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
            (true, include_str!("cases/module_items.raw.js")),
            (true, include_str!("cases/module_items_2.js")),
            (true, include_str!("cases/module_items_3.js")),
            (true, include_str!("cases/module_items_4.js")),
            (true, include_str!("cases/module_items_5.raw.js")),
            (true, include_str!("cases/module_items_6.js")),
            (false, include_str!("cases/module_items_7.raw.js")),
            (false, include_str!("cases/module_items_8.raw.js")),
            (false, include_str!("cases/module_items_9.raw.js")),
            (false, include_str!("cases/module_items_10.raw.js")),
            (false, include_str!("cases/module_items_11.raw.js")),
            (false, include_str!("cases/module_items_12.raw.js")),
            (false, include_str!("cases/module_items_13.raw.js")),
            (false, include_str!("cases/module_items_14.raw.js")),
            (false, include_str!("cases/module_items_15.raw.js")),
            (false, include_str!("cases/module_items_16.raw.js")),
            (false, include_str!("cases/module_items_17.raw.js")),
            (false, include_str!("cases/module_items_18.raw.js")),
            (false, include_str!("cases/module_items_19.raw.js")),
            (false, include_str!("cases/module_items_20.raw.js")),
            (false, include_str!("cases/module_items_21.raw.js")),
            (false, include_str!("cases/module_items_22.raw.js")),
            (false, include_str!("cases/module_items_23.raw.js")),
            (false, include_str!("cases/module_items_24.raw.js")),
            (false, include_str!("cases/module_items_25.raw.js")),
            (false, include_str!("cases/module_items_26.raw.js")),
        ],
    );
    scope_cases(
        false,
        &[
            (false, include_str!("cases/module_items_27.raw.js")),
            (false, include_str!("cases/module_items_28.raw.js")),
        ],
    );
}

/// Export names compare after decoding and must be well-formed Unicode.
/// Each attribute clause has a separate set of string keys.
#[test]
fn module_names() {
    scope_cases(
        true,
        &[
            (true, include_str!("cases/module_names.raw.js")),
            (true, include_str!("cases/module_names_2.js")),
            (true, include_str!("cases/module_names_3.js")),
            (false, include_str!("cases/module_names_4.raw.js")),
            (false, include_str!("cases/module_names_5.raw.js")),
            (false, include_str!("cases/module_names_6.raw.js")),
            (false, include_str!("cases/module_names_7.raw.js")),
            (false, include_str!("cases/module_names_8.raw.js")),
            (false, include_str!("cases/module_names_9.raw.js")),
            (false, include_str!("cases/module_names_10.raw.js")),
            (false, include_str!("cases/module_names_11.raw.js")),
            (false, include_str!("cases/module_names_12.raw.js")),
            (false, include_str!("cases/module_names_13.raw.js")),
            (false, include_str!("cases/module_names_14.raw.js")),
        ],
    );
}

/// A probe chain wrapping around the name table must distinguish exports
/// and separate attribute clauses, while rejecting aliases within a clause.
#[test]
fn module_name_probe_wraps() {
    // With 31 nodes every name ending in 'z' starts in the same bucket.
    let prefix = include_str!("cases/module_name_probe_wraps.raw.js");
    let valid = format!(
        include_str!("cases/module_name_probe_wraps.js.in"),
        prefix = prefix
    );
    check_module_work(&valid);
    let duplicate = format!(
        include_str!("cases/module_name_probe_wraps_2.js.in"),
        prefix = prefix
    );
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
    check_module_work(include_str!("cases/module_work.js"));
    check_module_work(include_str!("cases/module_work_2.raw.js"));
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
    let source = include_str!("cases/arithmetic.raw.js");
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
    let source = include_str!("cases/member_precedence.raw.js");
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
    let source = include_str!("cases/nested_templates.raw.js");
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
        include_str!("cases/member_grammar.js"),
        include_str!("cases/member_grammar_2.js"),
        include_str!("cases/member_grammar_3.js"),
        include_str!("cases/member_grammar_4.js"),
        include_str!("cases/member_grammar_5.js"),
        include_str!("cases/member_grammar_6.raw.js"),
        include_str!("cases/member_grammar_7.raw.js"),
        include_str!("cases/member_grammar_8.js"),
        include_str!("cases/member_grammar_9.js"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, src, false, false)).unwrap_or_else(|e| panic!("{src}: {e}"));
    }
    let mut budget = Budget::new(&Policy::default());
    run(parse(
        &host,
        &mut budget,
        include_str!("cases/member_grammar_10.js"),
        true,
        false,
    ))
    .unwrap();
    for src in [
        include_str!("cases/member_grammar_11.raw.js"),
        include_str!("cases/member_grammar_12.raw.js"),
        include_str!("cases/member_grammar_13.raw.js"),
        include_str!("cases/member_grammar_14.raw.js"),
        include_str!("cases/member_grammar_15.raw.js"),
        include_str!("cases/import_phases_10.raw.js"),
        include_str!("cases/member_grammar_16.raw.js"),
        include_str!("cases/member_grammar_17.raw.js"),
        include_str!("cases/member_grammar_18.raw.js"),
        include_str!("cases/member_grammar_19.raw.js"),
        include_str!("cases/member_grammar_20.raw.js"),
        include_str!("cases/member_grammar_21.raw.js"),
        include_str!("cases/member_grammar_22.raw.js"),
        include_str!("cases/member_grammar_23.raw.js"),
        include_str!("cases/member_grammar_24.raw.js"),
        include_str!("cases/member_grammar_25.raw.js"),
        include_str!("cases/member_grammar_26.raw.js"),
        include_str!("cases/member_grammar_27.raw.js"),
        include_str!("cases/member_grammar_28.raw.js"),
        include_str!("cases/member_grammar_29.raw.js"),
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
    let source = include_str!("cases/prototype_setter.raw.js");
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
            include_str!("cases/nested_patterns.raw.js"),
            Kind::ObjectBinding,
            Kind::ArrayBinding,
            Kind::BindingIdentifier,
        ),
        (
            include_str!("cases/nested_patterns_2.js"),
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
        include_str!("cases/cover_grammar_errors.raw.js"),
        include_str!("cases/cover_grammar_errors_2.raw.js"),
        include_str!("cases/cover_grammar_errors_3.raw.js"),
        include_str!("cases/cover_grammar_errors_4.raw.js"),
        include_str!("cases/cover_grammar_errors_5.js"),
        include_str!("cases/cover_grammar_errors_6.js"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(
            run(parse(&host, &mut budget, source, false, true)).is_ok(),
            "{source}"
        );
    }
    for source in [
        include_str!("cases/cover_grammar_errors_7.raw.js"),
        include_str!("cases/cover_grammar_errors_8.raw.js"),
        include_str!("cases/cover_grammar_errors_9.raw.js"),
        include_str!("cases/cover_grammar_errors_10.raw.js"),
        include_str!("cases/cover_grammar_errors_11.raw.js"),
        include_str!("cases/cover_grammar_errors_12.raw.js"),
        include_str!("cases/cover_grammar_errors_13.raw.js"),
        include_str!("cases/cover_grammar_errors_14.raw.js"),
        include_str!("cases/cover_grammar_errors_15.raw.js"),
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
        (
            include_str!("cases/typed_early_errors.raw.js"),
            11,
            GrammarSyntax::AsyncForOf,
        ),
        (
            include_str!("cases/typed_early_errors_2.raw.js"),
            2,
            GrammarSyntax::ShorthandInitializer,
        ),
        (
            include_str!("cases/typed_early_errors_3.raw.js"),
            7,
            GrammarSyntax::ShorthandInitializer,
        ),
        (
            include_str!("cases/typed_early_errors_4.raw.js"),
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
        (
            include_str!("cases/pattern_errors.raw.js"),
            1,
            GrammarSyntax::ArrayRestComma,
        ),
        (
            include_str!("cases/pattern_errors_2.raw.js"),
            1,
            GrammarSyntax::ArrayRestComma,
        ),
        (
            include_str!("cases/pattern_errors_3.raw.js"),
            4,
            GrammarSyntax::ArrayRestInitializer,
        ),
        (
            include_str!("cases/pattern_errors_4.raw.js"),
            1,
            GrammarSyntax::InvalidPatternTarget,
        ),
        (
            include_str!("cases/pattern_errors_5.raw.js"),
            1,
            GrammarSyntax::StrictArguments {
                shorthand_initializer: false,
            },
        ),
        (
            include_str!("cases/pattern_errors_6.raw.js"),
            5,
            GrammarSyntax::StrictEval {
                shorthand_initializer: false,
            },
        ),
        (
            include_str!("cases/pattern_errors_7.raw.js"),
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
        include_str!("cases/yield_is_not_a_target.raw.js"),
        include_str!("cases/yield_is_not_a_target_2.raw.js"),
        include_str!("cases/yield_is_not_a_target_3.raw.js"),
        include_str!("cases/yield_is_not_a_target_4.raw.js"),
        include_str!("cases/yield_is_not_a_target_5.raw.js"),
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
    let source = include_str!("cases/class_elements.raw.js");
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
                (true, include_str!("cases/ordinary_class_member_names.js")),
                (
                    true,
                    include_str!("cases/ordinary_class_member_names_2.raw.js"),
                ),
                (
                    true,
                    &format!(
                        include_str!("cases/ordinary_class_member_names_3.js.in"),
                        cr = '\r'
                    ),
                ),
                (
                    true,
                    include_str!("cases/ordinary_class_member_names_4.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/ordinary_class_member_names_5.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/ordinary_class_member_names_6.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/ordinary_class_member_names_7.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/ordinary_class_member_names_8.raw.js"),
                ),
                (
                    false,
                    include_str!("cases/ordinary_class_member_names_9.raw.js"),
                ),
            ],
        );
    }
    scope_cases(
        true,
        &[
            (
                false,
                include_str!("cases/ordinary_class_member_names_10.raw.js"),
            ),
            (
                false,
                include_str!("cases/ordinary_class_member_names_11.raw.js"),
            ),
        ],
    );
}

/// Private names allow forward and outer references, and only a matched
/// getter/setter pair may declare the same name twice.
#[test]
fn class_private_names() {
    let host = Storage::default();
    for source in [
        include_str!("cases/class_private_names.raw.js"),
        include_str!("cases/class_private_names_2.js"),
        include_str!("cases/class_private_names_3.js"),
        include_str!("cases/class_private_names_4.js"),
        include_str!("cases/class_private_names_5.js"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for source in [
        include_str!("cases/class_private_names_6.raw.js"),
        include_str!("cases/class_private_names_7.raw.js"),
        include_str!("cases/class_private_names_8.raw.js"),
        include_str!("cases/class_private_names_9.raw.js"),
        include_str!("cases/class_private_names_10.raw.js"),
        include_str!("cases/class_private_names_11.raw.js"),
        include_str!("cases/class_private_names_12.raw.js"),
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
        (
            include_str!("cases/class_declaration_forms.raw.js"),
            false,
            Kind::ClassDeclaration,
        ),
        (
            include_str!("cases/module_items_4.js"),
            true,
            Kind::ClassDeclaration,
        ),
        (
            include_str!("cases/class_declaration_forms_2.js"),
            false,
            Kind::ClassExpression,
        ),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let tree = run(parse(&host, &mut budget, source, module, false)).unwrap();
        let nodes = tree.nodes().unwrap();
        let class = nodes.iter().position(|node| node.kind == kind).unwrap();
        assert!(nodes[..=class].iter().all(|node| node.strict));
    }
    for (source, offset) in [
        (include_str!("cases/class_declaration_forms_3.raw.js"), 6),
        (include_str!("cases/class_declaration_forms_4.raw.js"), 9),
    ] {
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
    let mut source = String::from(include_str!("cases/many_private_names.raw.js"));
    for index in 0..8192 {
        write!(
            source,
            include_str!("cases/many_private_names.js.in"),
            index = index
        )
        .unwrap();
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
    source.push_str(include_str!("cases/many_private_names_2.raw.js"));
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
        include_str!("cases/class_names_and_initializers.js"),
        include_str!("cases/class_names_and_initializers_2.js"),
        include_str!("cases/class_names_and_initializers_3.raw.js"),
        include_str!("cases/class_names_and_initializers_4.js"),
        include_str!("cases/class_names_and_initializers_5.js"),
        include_str!("cases/class_names_and_initializers_6.js"),
    ] {
        let mut budget = Budget::new(&Policy::default());
        run(parse(&host, &mut budget, source, false, false))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for source in [
        include_str!("cases/class_names_and_initializers_7.raw.js"),
        include_str!("cases/class_names_and_initializers_8.raw.js"),
        include_str!("cases/class_names_and_initializers_9.raw.js"),
        include_str!("cases/class_names_and_initializers_10.raw.js"),
        include_str!("cases/class_names_and_initializers_11.raw.js"),
        include_str!("cases/class_names_and_initializers_12.raw.js"),
        include_str!("cases/class_names_and_initializers_13.raw.js"),
        include_str!("cases/class_names_and_initializers_14.raw.js"),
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
    let source = include_str!("cases/strictness.raw.js");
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
        include_str!("cases/strictness_2.raw.js"),
        include_str!("cases/strictness_3.raw.js"),
        include_str!("cases/strictness_4.raw.js"),
        include_str!("cases/strictness_5.raw.js"),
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
    for source in [
        include_str!("cases/strictness_6.raw.js"),
        include_str!("cases/strictness_7.raw.js"),
    ] {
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
        (
            include_str!("cases/regexp_early_errors.raw.js"),
            RegExpSyntax::UnclosedGroup,
        ),
        (
            include_str!("cases/regexp_early_errors_2.raw.js"),
            RegExpSyntax::Flags,
        ),
        (
            include_str!("cases/regexp_early_errors_3.raw.js"),
            RegExpSyntax::AtomCharacter,
        ),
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
    let source = include_str!("cases/regexp_early_errors_4.raw.js");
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
            (true, include_str!("cases/parameter_directives.js")),
            (true, include_str!("cases/parameter_directives_2.raw.js")),
            (true, include_str!("cases/parameter_directives_3.raw.js")),
            (true, include_str!("cases/parameter_directives_4.raw.js")),
            (true, include_str!("cases/parameter_directives_5.js")),
            (true, include_str!("cases/parameter_directives_6.raw.js")),
            (true, include_str!("cases/parameter_directives_7.js")),
            (false, include_str!("cases/parameter_directives_8.raw.js")),
            (false, include_str!("cases/parameter_directives_9.raw.js")),
            (false, include_str!("cases/parameter_directives_10.raw.js")),
            (false, include_str!("cases/parameter_directives_11.raw.js")),
            (false, include_str!("cases/parameter_directives_12.raw.js")),
            (false, include_str!("cases/parameter_directives_13.raw.js")),
            (false, include_str!("cases/parameter_directives_14.raw.js")),
            (false, include_str!("cases/parameter_directives_15.raw.js")),
            (false, include_str!("cases/parameter_directives_16.raw.js")),
            (false, include_str!("cases/parameter_directives_17.raw.js")),
            (false, include_str!("cases/parameter_directives_18.raw.js")),
        ],
    );
}

/// Reopening a writable host view can erase directive strictness in place.
#[test]
fn preserve_strictness() {
    let host = Storage {
        clear_strict: true,
        ..Storage::default()
    };
    let mut budget = Budget::new(&Policy::default());
    for source in [
        include_str!("cases/preserve_strictness.raw.js"),
        include_str!("cases/preserve_strictness_2.raw.js"),
    ] {
        let result = run(parse(&host, &mut budget, source, false, false));
        assert!(
            matches!(result, Err(ParseError::Syntax(_))),
            "{source}: {:?}",
            result.as_ref().err()
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    let tree = run(parse(
        &host,
        &mut budget,
        include_str!("cases/preserve_strictness_3.js"),
        false,
        false,
    ))
    .unwrap();
    assert!(tree.nodes().unwrap().last().unwrap().strict);
    assert_eq!(budget.used(Resource::MemoryBytes), tree.storage_bytes());
}
