#![forbid(unsafe_code)]
#![cfg(test)]

use lexer::Goal;
use parse_core::{Context, Cursor, Error, Reader, span};
use syntax::{Id, Kind};

/// Lookahead does not commit text or discard line terminators used for ASI.
#[test]
fn lookahead() -> Result<(), Error> {
    let mut cursor = Cursor::new("one/*\n*/two three;", false);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut []);
    assert_eq!(reader.lookahead2()?.raw, "three");
    assert!(reader.lookahead()?.newline);
    assert_eq!(reader.position(), 0);
    assert_eq!(reader.scan(Goal::RegExp)?.raw, "one");
    reader.semicolon()?;
    assert_eq!(reader.bump()?.raw, "two");
    assert!(matches!(reader.semicolon(), Err(Error::Syntax(_))));
    reader.expect("three")?;
    reader.semicolon()?;
    reader.semicolon()?;
    Ok(())
}

/// Building a parent links entire subtrees in source order and retains
/// separate operator and expression spans.
#[test]
fn links() -> Result<(), Error> {
    let source = "3 - 4";
    let mut cursor = Cursor::new(source, false);
    let mut nodes = Vec::new();
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut nodes);
    let mark = reader.mark()?;
    let token = reader.bump()?;
    let left = reader.leaf(Kind::Number, token)?;
    let operator = span(reader.expect("-")?)?;
    let first = reader.finish().ok_or(Error::InvalidState)?;
    nodes.push(first);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut nodes);
    let token = reader.bump()?;
    let right = reader.leaf(Kind::Number, token)?;
    assert_eq!(reader.last()?, right);
    let second = reader.finish().ok_or(Error::InvalidState)?;
    nodes.push(second);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut nodes);
    let root = reader.emit(Kind::Binary, mark, operator)?;
    assert_eq!(root.index(), 2);
    assert_eq!(reader.node(root)?.span.text(source), Some(source));
    assert_eq!(reader.node(root)?.token.text(source), Some("-"));
    assert_eq!(reader.node(root)?.first_child, Some(left));
    assert_eq!(reader.node(left)?.next, Some(right));
    assert_eq!(reader.node(right)?.parent, Some(root));
    assert_eq!(
        reader.node(Id::new(3).ok_or(Error::Overflow)?),
        Err(Error::InvalidState)
    );
    Ok(())
}

/// Contextual keywords are decided by the production, including nested
/// functions that remove the outer module's Await grammar parameter.
#[test]
fn keywords() {
    assert!(parse_core::reserved("enum"));
    for name in ["let", "yield", "await", "using", "of", r"els\u{65}"] {
        assert!(!parse_core::reserved(name));
    }
    let mut context = Context {
        module: true,
        ..Context::default()
    };
    assert!(context.allows_await());
    context.function = parse_core::FunctionKind::Normal;
    assert!(!context.allows_await());
    context.function = parse_core::FunctionKind::AsyncGenerator;
    assert!(context.allows_await() && context.allows_yield());
    assert!(Kind::Arrow.is_function());
    assert!(!Kind::Method.is_function());
}
