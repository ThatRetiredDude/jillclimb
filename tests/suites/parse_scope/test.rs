//! Direct tests of temporary name storage, work accounting and cancellation.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

struct CancelAfter(AtomicUsize);

impl Host for CancelAfter {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.0
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_err()
    }
}

// Eight slots force the names 'a' and 'i' in the same scope to collide.
fn pair() -> [Node; 8] {
    let mut nodes = [Node::default(); 8];
    for (index, token) in [
        (0, Span { start: 0, end: 1 }),
        (3, Span { start: 2, end: 8 }),
    ] {
        nodes[index] = Node {
            kind: Kind::BindingIdentifier,
            token,
            parent: Id::new(index + 1),
            ..Node::default()
        };
        nodes[index + 1] = Node {
            kind: Kind::Binding,
            first_child: Id::new(index),
            parent: Id::new(index + 2),
            ..Node::default()
        };
        nodes[index + 2] = Node {
            kind: Kind::Let,
            first_child: Id::new(index + 1),
            parent: Id::new(6),
            ..Node::default()
        };
    }
    nodes[2].next = Id::new(5);
    nodes[6].kind = Kind::Block;
    nodes[6].first_child = Id::new(2);
    nodes[6].parent = Id::new(7);
    nodes[7].kind = Kind::Script;
    nodes[7].first_child = Id::new(6);
    nodes
}

/// A hash collision does not imply equality. Escaped equal names conflict.
#[test]
fn decoded_names() {
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    let mut budget = Budget::new(&Policy::default());
    let mut nodes = pair();
    jillclimb_parse_scope::check(&host, &mut budget, r"a \u0069", &mut nodes).unwrap();
    assert_eq!(nodes, pair());
    let result = jillclimb_parse_scope::check(&host, &mut budget, r"a \u0061", &mut nodes);
    assert!(matches!(result, Err(ParseError::Syntax(2))));
    assert_eq!(nodes, pair());
}

/// Every refusal and cancellation point releases the scratch table and permits retry.
#[test]
fn all_stops() {
    let mut policy = Policy::permissive();
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    let mut nodes = pair();
    let mut budget = Budget::new(&policy);
    let source = r"a \u0069";
    jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes).unwrap();
    let polls = usize::MAX - host.0.load(Relaxed);
    let work = budget.used(Resource::ParseWork);
    for left in 0..polls {
        let cancel = CancelAfter(AtomicUsize::new(left));
        let result =
            jillclimb_parse_scope::check(&cancel, &mut Budget::new(&policy), source, &mut nodes);
        assert!(matches!(result, Err(ParseError::Fault(Fault::Cancelled))));
        assert_eq!(nodes, pair());
    }
    for limit in 0..work {
        policy.set(Resource::ParseWork, Limit::Finite(limit));
        let result =
            jillclimb_parse_scope::check(&host, &mut Budget::new(&policy), source, &mut nodes);
        assert!(matches!(
            result,
            Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
        ));
        assert_eq!(nodes, pair());
    }
    policy.set(Resource::ParseWork, Limit::Finite(work));
    jillclimb_parse_scope::check(&host, &mut Budget::new(&policy), source, &mut nodes).unwrap();
    assert_eq!(nodes, pair());
}

/// No tentative annotation, including an overridden global generator,
/// survives cancellation of the name pass.
#[test]
fn cancelled_function_bindings() {
    let mut tree = pair();
    for index in [0, 3] {
        tree[index].parent = Id::new(index + 2);
        tree[index + 1] = Node::default();
        tree[index + 2].kind = Kind::FunctionDeclaration;
        tree[index + 2].first_child = Id::new(index);
    }
    let mut globals = tree;
    globals[6] = Node::default();
    globals[7].first_child = Id::new(2);
    globals[2].kind = Kind::GeneratorDeclaration;
    globals[2].parent = Id::new(7);
    globals[5].parent = Id::new(7);
    for (tree, source) in [
        (tree, r"a \u0069"),
        (tree, r"a \u0061"),
        (globals, r"a \u0061"),
    ] {
        let host = CancelAfter(AtomicUsize::new(usize::MAX));
        let mut budget = Budget::new(&Policy::permissive());
        let mut nodes = tree;
        jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes).unwrap();
        assert_ne!(nodes, tree);
        for polls in 0..usize::MAX - host.0.load(Relaxed) {
            let host = CancelAfter(AtomicUsize::new(polls));
            let mut nodes = tree;
            let result = jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes);
            assert_eq!(result, Err(ParseError::Fault(Fault::Cancelled)));
            assert_eq!(nodes, tree);
        }
    }
}

/// A broken parent link must not cycle even with unlimited work.
#[test]
fn cycle() {
    let mut nodes = pair();
    nodes[1].parent = Id::new(1);
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    let mut budget = Budget::new(&Policy::permissive());
    let result = jillclimb_parse_scope::check(&host, &mut budget, r"a \u0069", &mut nodes);
    assert!(matches!(
        result,
        Err(ParseError::Fault(Fault::InvalidState))
    ));
}
