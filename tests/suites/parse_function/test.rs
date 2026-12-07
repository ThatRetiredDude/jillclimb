#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_parse_core::{
    Action, Context, Cursor, Error, Form, FunctionKind, ParseError, Reader, Rule,
};
use jillclimb_parse_function::{State, check};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

struct TestHost;

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        false
    }
}

fn start(source: &str, rule: Rule) -> Result<(Action, Option<Node>), Error> {
    let mut cursor = Cursor::new(source, true);
    let outer = Context {
        strict: true,
        module: true,
        function: FunctionKind::Generator,
    };
    let mut reader = Reader::new(outer, &mut cursor, &mut []);
    let action = State::new(rule).step(&mut reader)?;
    Ok((action, reader.finish()))
}

/// Function parameter contexts reset Yield and Await while inheriting module and strict mode.
#[test]
fn function_headers() -> Result<(), Error> {
    for (source, function) in [
        ("function x()", FunctionKind::Normal),
        ("function* x()", FunctionKind::Generator),
        ("async function x()", FunctionKind::Async),
        ("async function* x()", FunctionKind::AsyncGenerator),
    ] {
        let (action, name) = start(source, Rule::Function(Form::Declaration))?;
        assert_eq!(
            action,
            Action::CallIn(
                Rule::Parameters,
                Context {
                    function,
                    strict: true,
                    module: true
                }
            )
        );
        assert_eq!(name.unwrap().kind, Kind::BindingIdentifier);
        assert_eq!(name.unwrap().token.text(source), Some("x"));
    }
    for form in [Form::Default, Form::Expression] {
        assert!(start("function ()", Rule::Function(form))?.1.is_none());
    }
    for source in ["function ()", "async/*\n*/function x()"] {
        assert!(matches!(
            start(source, Rule::Function(Form::Declaration)),
            Err(Error::Syntax(_))
        ));
    }
    Ok(())
}

/// A setter and a rest parameter must both finish the parameter list without any comma.
#[test]
fn final_parameter() -> Result<(), Error> {
    for (function, source, rest) in [
        (FunctionKind::Normal, "(...x,)", true),
        (FunctionKind::Setter, "(x,)", false),
    ] {
        let mut cursor = Cursor::new(source, false);
        let context = Context {
            function,
            ..Context::default()
        };
        let mut state = State::new(Rule::Parameters);
        let mut nodes = Vec::new();
        let mut reader = Reader::new(context, &mut cursor, &mut nodes);
        assert_eq!(state.step(&mut reader)?, Action::Call(Rule::BindingPattern));
        let token = reader.expect("x")?;
        reader.leaf(Kind::BindingIdentifier, token)?;
        let name = reader.finish().unwrap();
        nodes.push(name);
        if rest {
            let mut reader = Reader::new(context, &mut cursor, &mut nodes);
            assert_eq!(state.step(&mut reader)?, Action::Next);
            let rest = reader.finish().unwrap();
            assert_eq!(rest.kind, Kind::Rest);
            nodes.push(rest);
        }
        let mut reader = Reader::new(context, &mut cursor, &mut nodes);
        assert!(matches!(state.step(&mut reader), Err(Error::Syntax(_))));
    }
    Ok(())
}

/// Non-simple parameters reject a raw strict directive, including inside already-strict code.
#[test]
fn strict_directive() {
    let mut nodes = [
        Node {
            kind: Kind::ObjectBinding,
            ..Node::default()
        },
        Node {
            kind: Kind::Parameters,
            first_child: Id::new(0),
            next: Id::new(4),
            ..Node::default()
        },
        Node {
            kind: Kind::String,
            token: Span { start: 0, end: 12 },
            ..Node::default()
        },
        Node {
            kind: Kind::ExpressionStatement,
            first_child: Id::new(2),
            ..Node::default()
        },
        Node {
            kind: Kind::Block,
            strict: true,
            first_child: Id::new(3),
            ..Node::default()
        },
    ];
    let mut policy = Policy::default();
    let mut budget = Budget::new(&policy);
    assert_eq!(
        check(&TestHost, &mut budget, "'use strict'", &nodes),
        Err(ParseError::Syntax(0))
    );
    assert_eq!(
        check(&TestHost, &mut budget, "\"use sloppy\"", &nodes),
        Ok(())
    );
    nodes[2].kind = Kind::Group;
    assert_eq!(
        check(&TestHost, &mut budget, "'use strict'", &nodes),
        Ok(())
    );
    nodes[2].kind = Kind::String;
    nodes[0].kind = Kind::BindingIdentifier;
    assert_eq!(
        check(&TestHost, &mut budget, "'use strict'", &nodes),
        Ok(())
    );

    policy.set(Resource::ParseWork, Limit::Finite(3));
    assert_eq!(
        check(&TestHost, &mut Budget::new(&policy), "'use strict'", &nodes),
        Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
    );
}
