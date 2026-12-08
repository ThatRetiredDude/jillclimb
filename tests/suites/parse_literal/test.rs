#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_parse_core::ParseError;
use jillclimb_parse_literal::resolve;
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

struct TestHost {
    cancelled: bool,
}

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.cancelled
    }
}

/// A long chain of grouped assignment targets takes bounded native stack
/// and every edge traversed while unwrapping is charged to the caller.
#[test]
fn deep_target() {
    let host = TestHost { cancelled: false };
    let mut nodes = vec![Node {
        kind: Kind::Identifier,
        token: Span { start: 0, end: 1 },
        ..Node::default()
    }];
    for i in 0..10_000 {
        nodes.push(Node {
            kind: Kind::Group,
            first_child: Id::new(i),
            ..Node::default()
        });
    }
    nodes.push(Node {
        kind: Kind::PostfixUpdate,
        first_child: Id::new(10_000),
        ..Node::default()
    });
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    resolve(&host, &mut budget, "x", &mut nodes).unwrap();
    let cost = budget.used(Resource::ParseWork);
    assert!(cost >= 20_000);
    policy.set(Resource::ParseWork, Limit::Finite(cost));
    resolve(&host, &mut Budget::new(&policy), "x", &mut nodes).unwrap();
    for limit in [0, cost - 1] {
        policy.set(Resource::ParseWork, Limit::Finite(limit));
        assert_eq!(
            resolve(&host, &mut Budget::new(&policy), "x", &mut nodes),
            Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
        );
    }
    assert_eq!(
        resolve(
            &TestHost { cancelled: true },
            &mut Budget::new(&Policy::permissive()),
            "x",
            &mut nodes
        ),
        Err(ParseError::Fault(Fault::Cancelled))
    );
}

/// A cyclic child or sibling link must fail even with unlimited work.
#[test]
fn cyclic_links() {
    let host = TestHost { cancelled: false };
    for node in [
        Node {
            kind: Kind::Group,
            first_child: Id::new(0),
            ..Node::default()
        },
        Node {
            kind: Kind::Hole,
            next: Id::new(0),
            ..Node::default()
        },
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        assert_eq!(
            resolve(&host, &mut budget, "", &mut [node]),
            Err(ParseError::Fault(Fault::InvalidState))
        );
    }
}
