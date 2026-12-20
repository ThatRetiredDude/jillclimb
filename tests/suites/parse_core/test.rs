#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error as _;

use jillclimb_lexer::{Goal, Lexer, LiteralSyntax};
use jillclimb_parse_core::{
    Context, Cursor, Error, GrammarSyntax, ParseError, Reader, RegExpSyntax, span,
};
use jillclimb_policy::{Fault, Resource};
use jillclimb_syntax::{Id, Kind, Node};

/// Diagnostics retain the full offset, even beyond the exact Number range.
#[test]
fn byte_offsets() {
    for offset in [0, 100, usize::MAX] {
        assert_eq!(
            jillclimb_lexer::Error::Syntax(offset).to_string(),
            format!("invalid token at byte {offset}")
        );
        assert_eq!(
            Error::Syntax(offset).to_string(),
            format!("syntax error at byte {offset}")
        );
    }
}

/// Lookahead does not commit text or discard line terminators used for ASI.
#[test]
fn lookahead() -> Result<(), Error> {
    let mut cursor = Cursor::new(include_str!("cases/lookahead.raw.js"), false);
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

/// Cached division tokens cannot survive rescanning a slash as a regexp.
/// The next grammar step must see the actual end of the literal.
#[test]
fn change_of_lexical_goal() -> Result<(), Error> {
    let mut cursor = Cursor::new(include_str!("cases/change_of_lexical_goal.raw.js"), false);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut []);
    let slash = reader.lookahead2()?;
    assert_eq!(slash.raw, "/");
    assert_eq!(reader.lookahead2()?, slash);
    reader.expect("x")?;
    assert_eq!(reader.lookahead2()?.raw, "y");
    reader.expect("+")?;
    assert_eq!(reader.lookahead2()?.raw, "/");
    assert_eq!(reader.scan(Goal::RegExp)?.raw, "/y/u");
    reader.expect(";")?;
    assert_eq!(reader.peek()?.kind, jillclimb_lexer::Kind::Eof);
    Ok(())
}

/// Speculative lexical failures preserve byte offsets after multibyte text.
/// Retrying does not consume either cached token or expose the source in diagnostics.
#[test]
fn failed_lookahead_preserves_cursor_and_syntax_cause() -> Result<(), Error> {
    let source = include_str!("cases/failed_lookahead_preserves_cursor_and_syntax_cause.raw.js");
    let mut lexer = Lexer::new(source, false);
    lexer.scan(Goal::Div)?;
    lexer.scan(Goal::Div)?;
    let invalid = lexer.scan(Goal::Div).unwrap_err();
    assert_eq!(invalid, jillclimb_lexer::Error::Syntax(5));
    assert_eq!(invalid.to_string(), "invalid token at byte 5");
    let mut cursor = Cursor::new(source, false);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut []);
    for _ in 0..2 {
        let error = reader.lookahead2().unwrap_err();
        assert_eq!(reader.position(), 0);
        assert_eq!(error, Error::from(invalid));
        let parsed = ParseError::<Infallible>::from(error);
        assert_eq!(parsed, ParseError::Syntax(5));
        assert_eq!(parsed.to_string(), "syntax error at byte 5");
        assert!(parsed.source().is_none());
    }
    reader.expect("λ")?;
    reader.expect("+")?;
    assert_eq!(reader.bump().unwrap_err(), Error::Syntax(5));
    assert!(reader.finish().is_none());
    Ok(())
}

/// A scan that cannot call the host must keep its precise syntax or quota
/// error when its caller also supports a fallible host.
#[test]
fn widening_preserves_typed_causes() {
    type HostError = std::io::Error;

    let syntax = ParseError::Syntax(5).widen::<HostError>();
    assert!(matches!(syntax, ParseError::Syntax(5)));
    let rejection = Error::Grammar {
        offset: 11,
        cause: GrammarSyntax::AsyncForOf,
    };
    let grammar = ParseError::from(rejection).widen::<HostError>();
    assert_eq!(
        grammar.to_string(),
        format!("syntax error at byte 11: {}", GrammarSyntax::AsyncForOf)
    );
    for leaf in [rejection.source(), grammar.source()] {
        assert_eq!(
            leaf.unwrap().downcast_ref::<GrammarSyntax>(),
            Some(&GrammarSyntax::AsyncForOf)
        );
    }
    let literal = ParseError::Literal {
        offset: 9,
        cause: LiteralSyntax::Escape,
    }
    .widen::<HostError>();
    assert_eq!(
        literal.to_string(),
        "syntax error at byte 9: invalid string escape"
    );
    assert_eq!(
        literal.source().unwrap().downcast_ref::<LiteralSyntax>(),
        Some(&LiteralSyntax::Escape)
    );
    let pattern = ParseError::RegExp {
        offset: 7,
        cause: RegExpSyntax::AtomCharacter,
    }
    .widen::<HostError>();
    assert_eq!(
        pattern.to_string(),
        "syntax error at byte 7: invalid atom character"
    );
    assert_eq!(
        pattern.source().unwrap().downcast_ref::<RegExpSyntax>(),
        Some(&RegExpSyntax::AtomCharacter)
    );
    let quota = ParseError::Fault(Fault::Exhausted(Resource::ParseWork)).widen::<HostError>();
    assert!(matches!(
        quota.source().unwrap().downcast_ref::<Fault<HostError>>(),
        Some(Fault::Exhausted(Resource::ParseWork))
    ));
}

/// Building a parent links entire subtrees in source order and retains
/// separate operator and expression spans.
#[test]
fn links() -> Result<(), Error> {
    let source = include_str!("cases/links.raw.js");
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

/// A step publishes at most one pending root. Invalid extents and a
/// child whose subtree extends past itself cannot publish a replacement.
#[test]
fn failed_steps_preserve_the_pending_root() -> Result<(), Error> {
    let mut cursor = Cursor::new("7", false);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut []);
    let start = reader.mark()?;
    let token = reader.bump()?;
    let mut too_wide = token;
    too_wide.end = usize::MAX;
    let overflow = reader.leaf(Kind::Number, too_wide).unwrap_err();
    assert_eq!(overflow, Error::Overflow);
    let id = reader.leaf(Kind::Number, token)?;
    let original = reader.node(id)?;
    let duplicate = reader.leaf(Kind::String, token).unwrap_err();
    assert_eq!(duplicate, Error::InvalidState);
    assert_eq!(
        reader.emit(Kind::ExpressionStatement, start, original.token),
        Err(Error::InvalidState)
    );
    assert_eq!(reader.finish(), Some(original));

    let invalid = Node {
        subtree_start: 1,
        ..original
    };
    let mut nodes = [invalid];
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut nodes);
    assert_eq!(
        reader.emit(Kind::ExpressionStatement, start, original.token),
        Err(Error::InvalidState)
    );
    assert!(reader.finish().is_none());
    assert_eq!(nodes, [invalid]);
    nodes[0] = original;
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut nodes);
    let parent = reader.emit(Kind::ExpressionStatement, start, original.token)?;
    assert_eq!(reader.node(parent)?.first_child, Some(id));
    assert_eq!(reader.node(id)?.parent, Some(parent));

    let unsupported = jillclimb_lexer::Error::Unsupported(5);
    assert_eq!(unsupported.to_string(), "unsupported token at byte 5");
    for (error, message, cause) in [
        (
            Error::from(unsupported),
            "unsupported syntax",
            Fault::<Infallible>::Unsupported,
        ),
        (overflow, "syntax representation overflow", Fault::Overflow),
        (duplicate, "invalid parser state", Fault::InvalidState),
    ] {
        assert_eq!(error.to_string(), message);
        let parsed = ParseError::from(error);
        assert_eq!(parsed.to_string(), cause.to_string());
        assert_eq!(parsed.source().unwrap().downcast_ref(), Some(&cause));
        assert_eq!(parsed, ParseError::Fault(cause));
    }
    Ok(())
}

/// Contextual keywords are decided by the production, including nested
/// functions that remove the outer module's Await grammar parameter.
#[test]
fn keywords() {
    assert!(jillclimb_parse_core::reserved("enum"));
    for name in ["let", "yield", "await", "using", "of", r"els\u{65}"] {
        assert!(!jillclimb_parse_core::reserved(name));
    }
    let mut context = Context {
        module: true,
        ..Context::default()
    };
    assert!(context.allows_await());
    context.function = jillclimb_parse_core::FunctionKind::Normal;
    assert!(!context.allows_await());
    context.function = jillclimb_parse_core::FunctionKind::AsyncGenerator;
    assert!(context.allows_await() && context.allows_yield());
    assert!(Kind::Arrow.is_function());
    assert!(!Kind::Method.is_function());
}

/// A failed speculative scan leaves both cached tokens available and
/// preserves the original typed cause at every parser boundary.
#[test]
fn literal_lookahead() -> Result<(), Error> {
    let source = include_str!("cases/literal_lookahead.raw.js");
    let mut lexer = Lexer::new(source, false);
    lexer.scan(Goal::Div)?;
    lexer.scan(Goal::Div)?;
    let invalid = lexer.scan(Goal::Div).unwrap_err();
    let mut cursor = Cursor::new(source, false);
    let mut reader = Reader::new(Context::default(), &mut cursor, &mut []);
    let error = reader.lookahead2().unwrap_err();
    assert_eq!(reader.position(), 0);
    reader.expect("λ")?;
    reader.expect("+")?;
    assert_eq!(reader.bump().unwrap_err(), error);
    let parsed = ParseError::<Infallible>::from(error);
    assert_eq!(
        parsed,
        ParseError::Literal {
            offset: 5,
            cause: LiteralSyntax::Escape
        }
    );
    for leaf in [invalid.source(), error.source(), parsed.source()] {
        assert_eq!(
            leaf.unwrap().downcast_ref::<LiteralSyntax>(),
            Some(&LiteralSyntax::Escape)
        );
    }
    Ok(())
}
