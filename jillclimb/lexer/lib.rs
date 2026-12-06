//! ECMAScript lexical tokens borrowing the original source text.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

/// Copying a lexer preserves its position for lookahead under a different lexical goal.
#[derive(Clone, Copy, Debug)]
pub struct Lexer<'a> {
    remaining: &'a str,
    len: usize,
    module: bool,
}

impl<'a> Lexer<'a> {
    pub const fn new(source: &'a str, module: bool) -> Self {
        Self {
            remaining: source,
            len: source.len(),
            module,
        }
    }

    /// Byte offset of the next unconsumed source character, including trivia.
    pub const fn position(&self) -> usize {
        self.len.saturating_sub(self.remaining.len())
    }

    pub fn scan(&mut self, goal: Goal) -> Result<Token<'a>, Error> {
        let newline = self.skip_trivia()?;
        let input = self.remaining;
        let start = self.position();
        let kind = match input.chars().next() {
            None => Kind::Eof,
            Some(ch) if ch.is_ascii_alphabetic() || matches!(ch, '$' | '_') => {
                self.remaining = input.trim_start_matches(|ch: char| {
                    ch.is_ascii_alphanumeric() || matches!(ch, '$' | '_')
                });
                Kind::Identifier
            }
            Some(ch) if ch.is_ascii_digit() => {
                self.remaining = input.trim_start_matches(|ch: char| ch.is_ascii_digit());
                // TODO(anp) scan the remaining NumericLiteral productions.
                if (input.starts_with('0') && self.position().saturating_sub(start) != 1)
                    || self.remaining.starts_with(|ch: char| {
                        ch.is_ascii_alphabetic() || matches!(ch, '.' | '_' | '$' | '\\')
                    })
                {
                    return Err(Error::Unsupported(start));
                }
                Kind::Number
            }
            Some(ch) => {
                // TODO(anp) integrate literal, RegExp and Unicode identifier scanners.
                if !ch.is_ascii()
                    || matches!(ch, '\'' | '"' | '`' | '#' | '\\')
                    || (ch == '/' && matches!(goal, Goal::RegExp | Goal::RegExpOrTemplateTail))
                    || (ch == '}'
                        && matches!(goal, Goal::TemplateTail | Goal::RegExpOrTemplateTail))
                    || matches!(input.as_bytes(), [b'.', b'0'..=b'9', ..])
                {
                    return Err(Error::Unsupported(start));
                }
                self.remaining = punctuator(input).ok_or(Error::Syntax(start))?;
                Kind::Punctuator
            }
        };
        let end = self.position();
        let raw = input
            .get(..end.saturating_sub(start))
            .ok_or(Error::Syntax(start))?;
        Ok(Token {
            kind,
            raw,
            start,
            end,
            newline,
            escaped: false,
            legacy: false,
        })
    }

    fn skip_trivia(&mut self) -> Result<bool, Error> {
        let initial = self.position() == 0;
        let mut newline = false;
        if initial && self.remaining.starts_with("#!") {
            self.skip_line();
        }
        while !self.remaining.is_empty() {
            let input = self.remaining;
            if let Some(body) = input.strip_prefix("/*") {
                let (comment, rest) = body
                    .split_once("*/")
                    .ok_or_else(|| Error::Syntax(self.position()))?;
                newline |= comment.contains(line_terminator);
                self.remaining = rest;
            } else if input.starts_with("//")
                || (!self.module
                    && (input.starts_with("<!--")
                        || ((initial || newline) && input.starts_with("-->"))))
            {
                self.skip_line();
            } else {
                let mut chars = input.chars();
                match chars.next() {
                    Some(ch) if line_terminator(ch) => newline = true,
                    Some(' ' | '\t' | '\u{b}' | '\u{c}' | '\u{feff}') => {}
                    _ => break,
                }
                self.remaining = chars.as_str();
            }
        }
        Ok(newline)
    }

    fn skip_line(&mut self) {
        self.remaining = self.remaining.trim_start_matches(|ch| !line_terminator(ch));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Goal {
    Div,
    RegExp,
    TemplateTail,
    RegExpOrTemplateTail,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Token<'a> {
    pub kind: Kind,
    pub raw: &'a str,
    pub start: usize,
    pub end: usize,
    /// The preceding trivia contains at least one `LineTerminator`.
    pub newline: bool,
    /// A number or string forbidden in strict mode.
    pub legacy: bool,
    /// An `IdentifierName` containing a `UnicodeEscapeSequence`.
    pub escaped: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Eof,
    Punctuator,
    Identifier,
    PrivateIdentifier,
    Number,
    BigInt,
    String,
    RegExp,
    Template,
    TemplateHead,
    TemplateMiddle,
    TemplateTail,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Syntax(usize),
    Unsupported(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(offset) => write!(f, "invalid token at byte {offset}"),
            Self::Unsupported(offset) => write!(f, "unsupported token at byte {offset}"),
        }
    }
}

impl core::error::Error for Error {}

const fn line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn punctuator(input: &str) -> Option<&str> {
    let len = match input.as_bytes() {
        [b'>', b'>', b'>', b'=', ..] => 4,
        [b'.', b'.', b'.', ..]
        | [b'>', b'>', b'>' | b'=', ..]
        | [b'=' | b'!', b'=', b'=', ..]
        | [b'*', b'*', b'=', ..]
        | [b'<', b'<', b'=', ..]
        | [b'&', b'&', b'=', ..]
        | [b'|', b'|', b'=', ..]
        | [b'?', b'?', b'=', ..] => 3,
        [b'?', b'.', b'0'..=b'9', ..] => 1,
        [b'?', b'.' | b'?', ..]
        | [b'=' | b'>', b'>', ..]
        | [
            b'+' | b'-' | b'!' | b'=' | b'*' | b'/' | b'%' | b'^' | b'&' | b'|' | b'<' | b'>',
            b'=',
            ..,
        ]
        | [b'+', b'+', ..]
        | [b'-', b'-', ..]
        | [b'*', b'*', ..]
        | [b'&', b'&', ..]
        | [b'|', b'|', ..]
        | [b'<', b'<', ..] => 2,
        [
            b'{' | b'}' | b'(' | b')' | b'[' | b']' | b'.' | b';' | b',' | b'~' | b':' | b'?'
            | b'+' | b'-' | b'!' | b'=' | b'*' | b'/' | b'%' | b'^' | b'&' | b'|' | b'<' | b'>',
            ..,
        ] => 1,
        _ => return None,
    };
    input.get(len..)
}
