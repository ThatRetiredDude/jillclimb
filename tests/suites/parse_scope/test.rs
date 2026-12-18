//! Direct tests of temporary name storage, work accounting and cancellation.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Legacy, Node, Span};

struct CancelAfter(AtomicUsize);

impl Cancellation for CancelAfter {
    fn is_cancelled(&self) -> bool {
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

/// A broken second declaration discards the first name without refunding work.
/// Repairing only the broken node suffices for a retry on the same budget.
#[test]
fn incomplete_declaration() {
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    let source = r"a \u0069";
    for policy in [Policy::default(), Policy::permissive()] {
        for (index, kind, parent) in [
            (4, Kind::Binding, None),
            (5, Kind::Let, None),
            (5, Kind::ExpressionStatement, Id::new(6)),
        ] {
            let mut budget = Budget::new(&policy);
            let mut nodes = pair();
            nodes[index].kind = kind;
            nodes[index].parent = parent;
            let broken = nodes;
            let result = jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes);
            assert_eq!(result, Err(ParseError::Fault(Fault::InvalidState)));
            assert_eq!(nodes, broken);
            let spent = budget.used(Resource::ParseWork);
            assert!(spent > nodes.len());
            nodes[index] = pair()[index];
            jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes).unwrap();
            assert_eq!(nodes, pair());
            assert!(budget.used(Resource::ParseWork) > spent);
        }
    }
}

/// Reserve cleanup before writing. Once admitted, a full stale name table
/// terminates even with unlimited work and leaves all slots reusable.
#[test]
fn full_scratch_table() {
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    let source = r"a \u0069";
    let mut full = pair();
    for node in &mut full {
        node.scratch = Id::new(3);
    }
    for policy in [Policy::default(), Policy::permissive()] {
        let mut one_short = policy.clone();
        one_short.set(Resource::ParseWork, Limit::Finite(full.len() - 1));
        let mut budget = Budget::new(&one_short);
        let mut nodes = full;
        let result = jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes);
        assert_eq!(
            result,
            Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
        );
        assert_eq!(budget.used(Resource::ParseWork), 0);
        assert_eq!(nodes, full);
        let mut budget = Budget::new(&policy);
        let result = jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes);
        assert_eq!(result, Err(ParseError::Fault(Fault::InvalidState)));
        assert_eq!(nodes, pair());
        jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes).unwrap();
        assert_eq!(nodes, pair());
    }
}

/// Only a valid, free private name can ask the eval caller for a binding.
/// A name declared by the class or used as a bare operand skips the lookup.
#[test]
fn private_membership_scope() {
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    let free = include_str!("cases/private_membership_scope.raw.js");
    let local = include_str!("cases/private_membership_scope_2.raw.js");
    let wrong = include_str!("cases/private_membership_scope_3.raw.js");
    let mut tree = [Node::default(); 8];
    // Project the field key and its binary initializer in postorder.
    tree[7].kind = Kind::Script;
    for (i, (kind, parent)) in [
        (Kind::PrivateIdentifier, 4),
        (Kind::PrivateIdentifier, 3),
        (Kind::Identifier, 3),
        (Kind::Binary, 4),
        (Kind::Field, 5),
        (Kind::ClassBody, 6),
        (Kind::ClassExpression, 7),
    ]
    .into_iter()
    .enumerate()
    {
        tree[i].kind = kind;
        tree[i].parent = Id::new(parent);
        if tree[parent].first_child.is_none() {
            tree[parent].first_child = Id::new(i);
        }
    }
    tree[0].next = Id::new(3);
    tree[1].next = Id::new(2);
    tree[0].token = Span { start: 9, end: 11 };
    tree[1].token = Span { start: 14, end: 16 };
    tree[2].token = Span { start: 20, end: 21 };
    tree[3].token = Span { start: 17, end: 19 };
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut nodes = tree;
        let invalid = Err(ParseError::Fault(Fault::InvalidState));
        for (source, owner, grant, expected, calls) in [
            (free, Kind::Block, true, invalid, 0),
            (wrong, Kind::ClassBody, true, Err(ParseError::Syntax(14)), 0),
            (local, Kind::ClassBody, false, Ok(()), 0),
            (free, Kind::ClassBody, false, Err(ParseError::Syntax(14)), 1),
            (free, Kind::ClassBody, true, Ok(()), 1),
        ] {
            nodes[5].kind = owner;
            let original = nodes;
            let seen = AtomicUsize::new(0);
            let result = jillclimb_parse_scope::check_in::<_, Infallible>(
                &host,
                &mut budget,
                source,
                &mut nodes,
                |_, name| {
                    assert_eq!(name, "#y");
                    seen.fetch_add(1, Relaxed);
                    Ok(grant)
                },
            );
            assert_eq!(result, expected);
            assert_eq!(seen.load(Relaxed), calls);
            assert_eq!(nodes, original);
        }
    }
}

/// An unresolved private name or a failing resolver rolls back even an
/// earlier overridden function. Retry may reuse the same tree and budget.
#[test]
fn private_lookup_after_overrides() {
    let source = "f f #key in o";
    let mut tree = [Node::default(); 8];
    for (index, kind, start, end, parent) in [
        (0, Kind::BindingIdentifier, 0, 1, 1),
        (2, Kind::BindingIdentifier, 2, 3, 3),
        (4, Kind::PrivateIdentifier, 4, 8, 6),
        (5, Kind::Identifier, 12, 13, 6),
    ] {
        tree[index].kind = kind;
        tree[index].token = Span { start, end };
        tree[index].parent = Id::new(parent);
    }
    for (index, child, next) in [(1, 0, 3), (3, 2, 6)] {
        tree[index].kind = Kind::FunctionDeclaration;
        tree[index].first_child = Id::new(child);
        tree[index].next = Id::new(next);
        tree[index].parent = Id::new(7);
    }
    tree[4].next = Id::new(5);
    tree[6].kind = Kind::Binary;
    tree[6].token = Span { start: 9, end: 11 };
    tree[6].first_child = Id::new(4);
    tree[6].parent = Id::new(7);
    tree[7].kind = Kind::Script;
    tree[7].first_child = Id::new(1);
    let host = CancelAfter(AtomicUsize::new(usize::MAX));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut nodes = tree;
        let missing = jillclimb_parse_scope::check(&host, &mut budget, source, &mut nodes);
        assert_eq!(missing, Err(ParseError::Syntax(4)));
        assert_eq!(nodes, tree);
        let spent = budget.used(Resource::ParseWork);

        let refused = jillclimb_parse_scope::check_in::<_, Infallible>(
            &host,
            &mut budget,
            source,
            &mut nodes,
            |_, name| {
                assert_eq!(name, "#key");
                Err(Fault::Capacity)
            },
        );
        assert_eq!(refused, Err(ParseError::Fault(Fault::Capacity)));
        assert_eq!(nodes, tree);
        assert_eq!(budget.used(Resource::ParseWork), 2 * spent);

        let resolver =
            jillclimb_parse_scope::check_in(&host, &mut budget, source, &mut nodes, |_, _| {
                Err(Fault::Host(std::io::ErrorKind::PermissionDenied))
            });
        assert_eq!(
            resolver,
            Err(ParseError::Fault(Fault::Host(
                std::io::ErrorKind::PermissionDenied
            )))
        );
        assert_eq!(nodes, tree);
        assert_eq!(budget.used(Resource::ParseWork), 3 * spent);

        jillclimb_parse_scope::check_in::<_, Infallible>(
            &host,
            &mut budget,
            source,
            &mut nodes,
            |_, name| Ok(name == "#key"),
        )
        .unwrap();
        assert!(budget.used(Resource::ParseWork) > 3 * spent);
        assert_eq!(nodes[1].legacy, Legacy::Overridden);
        nodes[1].legacy = Legacy::None;
        assert_eq!(nodes, tree);
    }
}
