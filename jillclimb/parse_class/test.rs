#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use parse_class::{State, check};
use parse_core::{Action, Context, Cursor, Error, Form, ParseError, Reader, Rule};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use syntax::{Kind, Node};

struct TestHost;

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        false
    }
}

// These field declarations require no calls into other grammar productions.
fn fields(source: &str, form: Form) -> Result<Vec<Node>, Error> {
    let mut cursor = Cursor::new(source, false);
    let mut context = Context::default();
    let mut state = State::new(Rule::Class(form));
    let mut nodes = Vec::new();
    loop {
        let mut reader = Reader::new(context, &mut cursor, &mut nodes);
        let action = state.step(&mut reader)?;
        context = reader.context;
        if let Some(node) = reader.finish() {
            nodes.push(node);
        }
        if action == Action::Done {
            return Ok(nodes);
        }
        assert_eq!(action, Action::Next);
    }
}

/// Every class node is strict; anonymous declarations are limited to default exports.
#[test]
fn class_forms() {
    let nodes = fields("class C {; static #x\n #y}", Form::Declaration).unwrap();
    assert!(nodes.iter().all(|n| n.strict));
    assert!(nodes.iter().map(|n| n.kind).eq([
        Kind::BindingIdentifier,
        Kind::PrivateIdentifier,
        Kind::Field,
        Kind::Static,
        Kind::PrivateIdentifier,
        Kind::Field,
        Kind::ClassBody,
        Kind::ClassDeclaration,
    ]));
    assert_eq!(fields("class {}", Form::Declaration), Err(Error::Syntax(6)));
    assert_eq!(
        fields("class {}", Form::Default)
            .unwrap()
            .last()
            .unwrap()
            .kind,
        Kind::ClassDeclaration
    );
    assert_eq!(
        fields("class {}", Form::Expression)
            .unwrap()
            .last()
            .unwrap()
            .kind,
        Kind::ClassExpression
    );
}

/// Duplicate private names share a namespace across static and instance elements.
#[test]
fn private_names() {
    let source = r"class C {#x; static #\u0078}";
    let nodes = fields(source, Form::Declaration).unwrap();
    let mut budget = Budget::new(&Policy::default());
    assert_eq!(
        check(&TestHost, &mut budget, source, &nodes),
        Err(ParseError::Syntax(20))
    );
    assert_eq!(
        fields(r"class C {#\u0063onstructor}", Form::Declaration),
        Err(Error::Syntax(9))
    );
}

/// Repeated declaration comparisons consume parse work even in the permissive preset.
#[test]
fn private_name_work() {
    let source = "class {#aa; #ab; #ac}";
    let nodes = fields(source, Form::Expression).unwrap();
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    check(&TestHost, &mut budget, source, &nodes).unwrap();
    let work = budget.used(Resource::ParseWork);
    assert!(work >= nodes.len() + 3 * 6);
    policy.set(Resource::ParseWork, Limit::Finite(work));
    check(&TestHost, &mut Budget::new(&policy), source, &nodes).unwrap();
    policy.set(Resource::ParseWork, Limit::Finite(work - 1));
    assert_eq!(
        check(&TestHost, &mut Budget::new(&policy), source, &nodes),
        Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
    );
}
