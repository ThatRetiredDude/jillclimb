#![cfg(test)]
#![forbid(unsafe_code)]

use parse_class::State;
use parse_core::{Action, Context, Cursor, Error, Form, Reader, Rule};
use syntax::{Kind, Node};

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

/// Decoding escapes must not conceal the forbidden #constructor name.
#[test]
fn private_constructor() {
    assert_eq!(
        fields(r"class C {#\u0063onstructor}", Form::Declaration),
        Err(Error::Syntax(9))
    );
}
