#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_parse_context::{EvalScope, check};
use jillclimb_parse_core::{GrammarSyntax, ParseError};
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

struct TestHost;

impl Cancellation for TestHost {
    fn is_cancelled(&self) -> bool {
        false
    }
}

// Keep just the postorder path used by the contextual early-error checks.
fn strict_path<const N: usize>(kinds: [Kind; N]) -> [Node; N] {
    let mut nodes = [Node::default(); N];
    for (index, kind) in kinds.into_iter().enumerate() {
        nodes[index].kind = kind;
        nodes[index].strict = true;
        if index > 0 {
            nodes[index].first_child = Id::new(index - 1);
            nodes[index - 1].parent = Id::new(index);
        }
    }
    nodes
}

/// The spelling limit applies to decoded names, including arbitrarily padded Unicode escapes.
#[test]
fn escaped_names() {
    let root = Node {
        kind: Kind::Script,
        first_child: Id::new(0),
        ..Node::default()
    };
    let keyword = r"\u{00000000000069}nstanceof";
    for (name, expected) in [
        (
            keyword,
            Err(ParseError::Grammar {
                offset: 0,
                cause: GrammarSyntax::EscapedKeyword { bytes: 27 },
            }),
        ),
        (r"implement\u0073", Err(ParseError::Syntax(0))),
        (r"\u0065val", Err(ParseError::Syntax(0))),
        ("instanceofx", Ok(())),
        ("implements_", Ok(())),
        ("Class", Ok(())),
        ("class𐀀", Ok(())),
    ] {
        let binding = Node {
            kind: Kind::BindingIdentifier,
            token: Span {
                start: 0,
                end: u32::try_from(name.len()).unwrap(),
            },
            parent: Id::new(1),
            strict: true,
            ..Node::default()
        };
        let mut budget = Budget::new(&Policy::default());
        let result = check(
            &TestHost,
            &mut budget,
            name,
            &[binding, root],
            EvalScope::Global,
        );
        assert_eq!(result, expected, "{name}");
        assert!(budget.used(Resource::ParseWork) >= name.len());
    }
}

/// Deep lexical walks are iterative and consume work on every ancestor edge.
/// A malformed parent cycle terminates even with all quotas disabled.
#[test]
fn ancestor_budget() {
    let mut nodes = vec![Node {
        kind: Kind::NewTarget,
        ..Node::default()
    }];
    for kind in
        std::iter::repeat_n(Kind::Group, 8192).chain([Kind::FunctionExpression, Kind::Script])
    {
        let parent = nodes.len();
        nodes.last_mut().unwrap().parent = Id::new(parent);
        nodes.push(Node {
            kind,
            first_child: Id::new(parent - 1),
            ..Node::default()
        });
    }
    let mut policy = Policy::permissive();
    let cost = nodes.len() + 8193;
    policy.set(Resource::ParseWork, Limit::Finite(cost));
    check(
        &TestHost,
        &mut Budget::new(&policy),
        "",
        &nodes,
        EvalScope::Global,
    )
    .unwrap();
    policy.set(Resource::ParseWork, Limit::Finite(cost - 1));
    assert_eq!(
        check(
            &TestHost,
            &mut Budget::new(&policy),
            "",
            &nodes,
            EvalScope::Global
        ),
        Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
    );
    nodes[8].parent = Id::new(8);
    assert_eq!(
        check(
            &TestHost,
            &mut Budget::new(&Policy::permissive()),
            "",
            &nodes,
            EvalScope::Global,
        ),
        Err(ParseError::Fault(Fault::InvalidState))
    );
}

/// Direct eval in a derived constructor admits `super()` at the script root.
/// Bare `super` and top-level module calls still produce syntax errors.
#[test]
fn eval_super_position() {
    for policy in [Policy::default(), Policy::permissive()] {
        let inspect = |source: &str, nodes: &[Node]| {
            check(
                &TestHost,
                &mut Budget::new(&policy),
                source,
                nodes,
                EvalScope::DerivedConstructor,
            )
        };
        let mut nodes = strict_path([Kind::Super, Kind::Call, Kind::Script]);
        nodes[0].token = Span { start: 5, end: 10 };
        let source = include_str!("cases/eval_super_position.raw.js");
        let syntax = Err(ParseError::Syntax(5));
        let invalid = Err(ParseError::Fault(Fault::InvalidState));
        assert_eq!(inspect(source, &nodes), Ok(()));
        nodes[2].kind = Kind::Module;
        assert_eq!(inspect(source, &nodes), syntax);
        nodes[2].kind = Kind::Script;
        nodes[1].kind = Kind::Group;
        assert_eq!(
            inspect(include_str!("cases/eval_super_position_2.raw.js"), &nodes),
            syntax
        );

        let mut argument = strict_path([Kind::This, Kind::Super, Kind::Call, Kind::Script]);
        argument[0].parent = Id::new(2);
        argument[0].next = Id::new(1);
        argument[1].first_child = None;
        argument[1].token = nodes[0].token;
        argument[2].first_child = Id::new(0);
        assert_eq!(
            inspect(
                include_str!("cases/eval_super_position_3.raw.js"),
                &argument
            ),
            syntax
        );

        nodes[1].kind = Kind::Call;
        nodes[1].parent = None;
        assert_eq!(inspect(source, &nodes), invalid);
        assert_eq!(inspect(source, &nodes[..2]), invalid);
        nodes[1].parent = Id::new(2);
        assert_eq!(inspect(source, &nodes), Ok(()));
    }
}

/// A constructor can use `super()` only in the body of a derived class.
/// Wrong ancestor kinds fail distinctly from a base class syntax error.
#[test]
fn constructor_ancestry() {
    let derived = include_str!("cases/constructor_ancestry.raw.js");
    let mut nodes = strict_path([
        Kind::Extends,
        Kind::Super,
        Kind::Call,
        Kind::FunctionExpression,
        Kind::Constructor,
        Kind::ClassBody,
        Kind::ClassExpression,
        Kind::Script,
    ]);
    nodes[0].parent = Id::new(6);
    nodes[0].next = Id::new(5);
    nodes[1].first_child = None;
    nodes[1].token = Span { start: 35, end: 40 };
    nodes[6].first_child = Id::new(0);
    for policy in [Policy::default(), Policy::permissive()] {
        let inspect = |source: &str, tree: &[Node]| {
            check(
                &TestHost,
                &mut Budget::new(&policy),
                source,
                tree,
                EvalScope::Global,
            )
        };
        assert_eq!(inspect(derived, &nodes), Ok(()));
        let mut base = nodes;
        base[0].kind = Kind::BindingIdentifier;
        base[0].token = Span { start: 7, end: 8 };
        base[1].token = Span { start: 24, end: 29 };
        assert_eq!(
            inspect(include_str!("cases/constructor_ancestry_2.raw.js"), &base),
            Err(ParseError::Syntax(24))
        );
        for index in [5, 6] {
            let mut malformed = nodes;
            malformed[index].kind = Kind::Block;
            assert_eq!(
                inspect(derived, &malformed),
                Err(ParseError::Fault(Fault::InvalidState))
            );
        }
    }
}

/// Strict deletion charges both edges through a group. A missing or cyclic
/// operand fails closed even with no work limit and remains safe to retry.
#[test]
fn grouped_delete_budget() {
    let mut nodes = strict_path([Kind::Number, Kind::Group, Kind::Unary, Kind::Script]);
    nodes[2].token = Span { start: 0, end: 6 };
    let inspect = |budget: &mut Budget, tree: &[Node]| {
        check(
            &TestHost,
            budget,
            include_str!("cases/grouped_delete_budget.raw.js"),
            tree,
            EvalScope::Global,
        )
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        for link in [None, Id::new(1), Id::new(2)] {
            let mut malformed = nodes;
            malformed[1].first_child = link;
            assert_eq!(
                inspect(&mut Budget::new(&policy), &malformed),
                Err(ParseError::Fault(Fault::InvalidState))
            );
        }
        let work = nodes.len() + 2;
        policy.set(Resource::ParseWork, Limit::Finite(work - 1));
        assert_eq!(
            inspect(&mut Budget::new(&policy), &nodes),
            Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
        );
        policy.set(Resource::ParseWork, Limit::Finite(work));
        let mut budget = Budget::new(&policy);
        assert_eq!(inspect(&mut budget, &nodes), Ok(()));
        assert_eq!(budget.used(Resource::ParseWork), work);
    }
}
