#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_lexer::{Error, Goal, Kind, Lexer, identifier_chars, numeric_parts};

/// Tokens preserve the original byte offsets and newlines hidden inside trivia.
#[test]
fn script() {
    let input = include_str!("lexer_cases/script.raw.js");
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
    let mut input = Lexer::new(include_str!("lexer_cases/slash.raw.js"), false);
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
    let mut input = Lexer::new(include_str!("lexer_cases/literals.raw.js"), false);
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

/// Decimal, legacy and radix-prefixed forms retain their spelling and base.
#[test]
fn numeric_values() {
    for (source, radix, body, kind, legacy) in [
        ("1_2.3_4e+5_6", 10, "1_2.3_4e+5_6", Kind::Number, false),
        ("0.E-03", 10, "0.E-03", Kind::Number, false),
        ("007", 8, "007", Kind::Number, true),
        ("078.1_2", 10, "078.1_2", Kind::Number, true),
        ("0B1_0", 2, "1_0", Kind::Number, false),
        ("0o17", 8, "17", Kind::Number, false),
        ("0xFe", 16, "Fe", Kind::Number, false),
        ("0n", 10, "0", Kind::BigInt, false),
        ("123_4n", 10, "123_4", Kind::BigInt, false),
        ("0XFF_FFn", 16, "FF_FF", Kind::BigInt, false),
    ] {
        let token = Lexer::new(source, false).scan(Goal::Div).unwrap();
        assert_eq!(token.raw, source);
        assert_eq!((token.kind, token.legacy), (kind, legacy));
        let (actual, digits) = numeric_parts(source);
        assert_eq!((actual.base(), digits), (radix, body));
    }
}

/// Incomplete radix or exponent, misplaced separators, fractional bigints
/// and trailing identifier starts cannot split into separate valid tokens.
#[test]
fn malformed_numbers() {
    for source in [
        "0b", "0b12", "0o8", "0x_", "1e", "1e+", "07e1", "1_.", "1._2", "1e_2", "0_1", "01_2",
        "08_9", "0xA__B", "0xFn0", "01n", "08n", "1.1n", ".4n", "1e2n", "1π", "3$a", r"0\u0041",
        "2n_",
    ] {
        assert_eq!(
            Lexer::new(source, false).scan(Goal::Div),
            Err(Error::Syntax(0)),
            "{source}"
        );
    }
}

/// Optional chaining excludes a following decimal digit. Legacy octal and
/// explicit radix integers leave a single property access dot unconsumed.
#[test]
fn dots() {
    let mut input = Lexer::new(include_str!("lexer_cases/dots.raw.js"), false);
    for expected in [
        "a", "?", ".3", ":", "07", ".", "b", ";", "42.", ".", "x", ";", "0x2", ".", "z", ";", "a",
        "?.", "[", "0", "]", "",
    ] {
        assert_eq!(input.scan(Goal::Div).unwrap().raw, expected);
    }
}

/// HTML comment extensions are script-only and HTML closing comments must
/// be preceded only by trivia on their line. A hashbang starts at offset zero.
#[test]
fn comment_context() {
    let text = include_str!("lexer_cases/comment_context.raw.js");
    let mut input = Lexer::new(text, false);
    for expected in ["a", "--", ">", "b", "c", ""] {
        assert_eq!(input.scan(Goal::Div).unwrap().raw, expected);
    }
    assert_eq!(Lexer::new(text, true).scan(Goal::Div).unwrap().raw, "--");
    assert_eq!(
        Lexer::new(" #!late", false).scan(Goal::Div),
        Err(Error::Syntax(1))
    );
    assert_eq!(
        Lexer::new("/*", false).scan(Goal::Div),
        Err(Error::Syntax(0))
    );
}

/// Punctuators choose their longest valid spelling without swallowing
/// an adjacent delimiter.
#[test]
fn punctuators() {
    let forms = "{ } ( ) [ ] . ... ; , < > <= >= == != === !== + - * % ** ++ -- \
        << >> >>> & | ^ ! ~ && || ?? ? : = += -= *= %= **= <<= >>= >>>= &= |= ^= \
        &&= ||= ??= => ?. / /=";
    for form in forms.split(' ') {
        let source = format!("{form};");
        let mut input = Lexer::new(&source, false);
        let token = input.scan(Goal::Div).unwrap();
        assert_eq!((token.kind, token.raw), (Kind::Punctuator, form));
        assert_eq!(input.scan(Goal::Div).unwrap().raw, ";");
    }
}
