#![forbid(unsafe_code)]
#![cfg(test)]

use lexer::{Error, Goal, Kind, Lexer, identifier_chars};

/// Tokens preserve the original byte offsets and newlines hidden inside trivia.
#[test]
fn script() {
    let input = "#!jill\nlet answer = 20/*\u{2028} */+22;";
    let mut lexer = Lexer::new(input, false);
    for (kind, raw, newline) in [
        (Kind::Identifier, "let", true),
        (Kind::Identifier, "answer", false),
        (Kind::Punctuator, "=", false),
        (Kind::Number, "20", false),
        (Kind::Punctuator, "+", true),
        (Kind::Number, "22", false),
        (Kind::Punctuator, ";", false),
        (Kind::Eof, "", false),
    ] {
        let token = lexer.scan(Goal::Div).unwrap();
        assert_eq!((token.kind, token.raw, token.newline), (kind, raw, newline));
        assert_eq!(input.get(token.start..token.end), Some(raw));
        assert_eq!(lexer.position(), token.end);
    }
}

/// Private and escaped names use the same Unicode character constraints as
/// unescaped names. Surrogate escapes never form an identifier together.
#[test]
fn identifiers() {
    for (source, expected, kind) in [
        (r"$\u0035", "$5", Kind::Identifier),
        (r"\u{10400}π", "𐐀π", Kind::Identifier),
        (r"#\u005f\u200D", "#_\u{200d}", Kind::PrivateIdentifier),
    ] {
        let token = Lexer::new(source, false).scan(Goal::Div).unwrap();
        assert!(token.escaped);
        assert_eq!(token.raw, source);
        assert_eq!(token.kind, kind);
        assert!(identifier_chars(token.raw).eq(expected.chars()));
    }
    for bad in [
        "#",
        "#1",
        r"\x41",
        r"\u0035",
        r"\uD801\uDC00",
        r"x\u0020",
        r"#\u0023",
    ] {
        assert_eq!(
            Lexer::new(bad, false).scan(Goal::Div),
            Err(Error::Syntax(0))
        );
    }
}

/// A regexp token consumes class slashes and escaped characters. Scanning
/// the same text in a division goal does not inspect a putative pattern.
#[test]
fn slash() {
    let mut input = Lexer::new(r"/=[/]\//gu;", false);
    let mut division = input;
    assert_eq!(division.scan(Goal::Div).unwrap().raw, "/=");
    let pattern = input.scan(Goal::RegExp).unwrap();
    assert_eq!(pattern.kind, Kind::RegExp);
    assert_eq!(pattern.raw, r"/=[/]\//gu");
    for bad in ["/[/", "/\\\n/", "/[a\u{2029}]/", "/end\\"] {
        assert_eq!(
            Lexer::new(bad, false).scan(Goal::RegExp),
            Err(Error::Syntax(0))
        );
    }
}

/// The substitution goal distinguishes braces from template segments and
/// preserves context-sensitive restrictions on escapes.
#[test]
fn literals() {
    let mut input = Lexer::new(r"`\8${'a\1'}\x`", false);
    let head = input.scan(Goal::Div).unwrap();
    assert_eq!(head.kind, Kind::TemplateHead);
    assert!(head.invalid_template());
    let string = input.scan(Goal::RegExp).unwrap();
    assert_eq!(string.kind, Kind::String);
    assert!(string.legacy);
    let mut ordinary = input;
    assert_eq!(ordinary.scan(Goal::Div).unwrap().raw, "}");
    let tail = input.scan(Goal::TemplateTail).unwrap();
    assert_eq!(tail.kind, Kind::TemplateTail);
    assert!(tail.invalid_template());
}
