#![forbid(unsafe_code)]
#![cfg(test)]

use lexer::{Goal, Kind, Lexer};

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
