#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_parse_context::{EvalScope, check};
use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

struct TestHost;

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        false
    }
}

/// The spelling limit applies to decoded names, including arbitrarily padded Unicode escapes.
#[test]
fn escaped_names() {
    let root = Node {
        kind: Kind::Script,
        first_child: Id::new(0),
        ..Node::default()
    };
    for (name, valid) in [
        (r"\u{00000000000069}nstanceof", false),
        (r"implement\u0073", false),
        (r"\u0065val", false),
        ("instanceofx", true),
        ("implements_", true),
        ("Class", true),
        ("class𐀀", true),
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
        assert_eq!(
            result,
            if valid {
                Ok(())
            } else {
                Err(ParseError::Syntax(0))
            }
        );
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
