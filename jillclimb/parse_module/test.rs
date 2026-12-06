#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use parse_core::{Action, Context, Cursor, Error, Form, ParseError, Reader, Rule};
use parse_module::{State, check};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use syntax::{Kind, Node, Span};

struct Embedder {
    cancelled: bool,
}

impl Host for Embedder {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.cancelled
    }
}

fn context() -> Context {
    Context {
        module: true,
        strict: true,
        ..Context::default()
    }
}

fn declarations(source: &str) -> Result<Vec<Node>, Error> {
    let mut cursor = Cursor::new(source, true);
    let mut nodes = Vec::new();
    let start = Reader::new(context(), &mut cursor, &mut nodes).mark()?;
    while !Reader::new(context(), &mut cursor, &mut nodes)
        .peek()?
        .raw
        .is_empty()
    {
        let mut state = State::new(Rule::ModuleItem);
        loop {
            let mut reader = Reader::new(context(), &mut cursor, &mut nodes);
            let action = state.step(&mut reader)?;
            if let Some(node) = reader.finish() {
                nodes.push(node);
            }
            match action {
                Action::Done => break,
                Action::Next => (),
                Action::Call(_) | Action::CallIn(_, _) => return Err(Error::Unsupported),
            }
        }
    }
    let mut reader = Reader::new(context(), &mut cursor, &mut nodes);
    reader.emit(Kind::Module, start, Span::default())?;
    let root = reader.finish().ok_or(Error::InvalidState)?;
    nodes.push(root);
    Ok(nodes)
}

/// Default and named bindings, arbitrary module names and attributes keep
/// distinct source spans, even for shorthand specifiers.
#[test]
fn imports() -> Result<(), Error> {
    let source = r#"import a, {"x y" as b, c,} from "local" with { type: "json", };"#;
    let nodes = declarations(source)?;
    let tokens: Vec<_> = nodes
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
    Ok(())
}

/// ASI after a request must not separate an optional from or with clause.
#[test]
fn requests() -> Result<(), Error> {
    let source = "import 'a'\nimport b, * as ns from 'b'\nexport {}\
        \nexport {default as d}\nfrom 'c'\nwith {}\nexport * as '' from 'd'";
    let nodes = declarations(source)?;
    let requests: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == Kind::String)
        .map(|n| n.token.text(source).unwrap())
        .collect();
    assert_eq!(requests, ["'a'", "'b'", "'c'", "'d'"]);
    Ok(())
}

/// Quoted local names, misplaced clauses and missing separators are errors.
#[test]
fn invalid_forms() {
    for source in [
        "import { 'name' } from 'm'",
        "import a, b from 'm'",
        "import *, {x} from 'm'",
        "import x from m",
        "import {}",
        "import {x y} from 'm'",
        "import 'm' with {a: true}",
        "export {'x'};",
        "export {'x' as y};",
        "export {a} with {type: 'json'}",
        "export *;",
        "export using x = resource;",
        "export await using x = resource;",
        "export async\nfunction f() {}",
        "export {x,,} from 'm'",
        "export * as 42 from 'm'",
        r"export {x as '\01'} from 'm'",
        r"import x fr\u006fm 'm'",
    ] {
        assert!(
            matches!(declarations(source), Err(Error::Syntax(_))),
            "{source}"
        );
    }
}

/// The default form allows anonymous declarations, and an async line break
/// starts an expression instead of an async function declaration.
#[test]
fn delegate_default() -> Result<(), Error> {
    for (source, rule) in [
        (
            "export default function () {}",
            Rule::Function(Form::Default),
        ),
        (
            "export default async function* () {}",
            Rule::Function(Form::Default),
        ),
        ("export default class {}", Rule::Class(Form::Default)),
        (
            "export default async\nfunction f() {}",
            Rule::Expression {
                min: 1,
                allow_in: true,
            },
        ),
        ("export var a = 1;", Rule::Item),
    ] {
        let mut cursor = Cursor::new(source, true);
        let mut reader = Reader::new(context(), &mut cursor, &mut []);
        assert_eq!(
            State::new(Rule::ModuleItem).step(&mut reader)?,
            Action::Call(rule)
        );
    }
    Ok(())
}

fn validate(source: &str) -> Result<(), ParseError<Infallible>> {
    let mut nodes = declarations(source)?;
    let mut budget = Budget::new(&Policy::default());
    let host = Embedder { cancelled: false };
    let result = check(&host, &mut budget, source, &mut nodes);
    assert!(nodes.iter().all(|n| n.scratch.is_none()));
    result
}

/// A module export name must be well-formed. A request specifier or attribute
/// key is just a string and may contain an isolated surrogate.
#[test]
fn names() {
    for source in [
        r"import {'\ud800' as x} from 'm'",
        r"export {'\udccc' as x} from 'm'",
        r"export * as '\ud800\ud800' from 'm'",
        r"export {x as '\ud801'} from 'm'",
        r"export {x as '\u{d800}'} from 'm'",
    ] {
        assert!(
            matches!(validate(source), Err(ParseError::Syntax(_))),
            "{source}"
        );
    }
    assert_eq!(
        validate(r"import {'\ud83d\udc08' as x} from '\ud800' with {'\ud800': '\udfff'}"),
        Ok(())
    );
}

/// Compare decoded names for aliases, namespace re-exports and attribute
/// keys, without conflating separate clauses, source names or hash collisions.
#[test]
fn duplicates() {
    for source in [
        r"export * as '\x78' from 'm'; export {x} from 'n'",
        r"export {a as '\u{1f408}', b as '\ud83d\udc08'} from 'm'",
        r"export {x as '', y as ''} from 'm'",
        r"import 'm' with {ty\u0070e: 'x', 'type': 'y'}",
        r"export * from 'm' with {a:'x', '\u0061':'y'}",
    ] {
        assert!(
            matches!(validate(source), Err(ParseError::Syntax(_))),
            "{source}"
        );
    }
    assert_eq!(
        validate("import 'm' with {type: 'json'}; export {x as type} from 'm' with {type: 'json'}"),
        Ok(())
    );
    assert_eq!(
        validate("export {x as Aa, x as BB, y as x} from 'm'"),
        Ok(())
    );
}

/// Name-hash collisions consume work. Even failure on the final operation
/// leaves scratch reusable, and unlimited work still respects cancellation.
#[test]
fn limits() -> Result<(), ParseError<Infallible>> {
    let source = "export {Aa, BB} from 'm'";
    let mut nodes = declarations(source)?;
    let host = Embedder { cancelled: false };
    let mut budget = Budget::new(&Policy::permissive());
    check(&host, &mut budget, source, &mut nodes)?;
    let work = budget.used(Resource::ParseWork);
    for limit in [0, work - 1, work] {
        let mut policy = Policy::permissive();
        policy.set(Resource::ParseWork, Limit::Finite(limit));
        let result = check(&host, &mut Budget::new(&policy), source, &mut nodes);
        if limit < work {
            assert_eq!(
                result,
                Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
            );
        } else {
            assert_eq!(result, Ok(()));
        }
        assert!(nodes.iter().all(|n| n.scratch.is_none()));
    }
    let cancelled = Embedder { cancelled: true };
    assert_eq!(
        check(&cancelled, &mut budget, source, &mut nodes),
        Err(ParseError::Fault(Fault::Cancelled))
    );
    Ok(())
}
