//! ECMAScript lexical tokens borrowing the original source text.
#![no_std]

use core::fmt;
use core::str::Chars;

use jillclimb_character::{
    LiteralRadix, is_identifier_part, is_identifier_start, is_line_terminator, is_white_space,
};

pub use jillclimb_literal::Error as LiteralSyntax;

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

    /// Scan one token in time linear in consumed bytes, including trivia.
    /// The parser supplies the goal and checks context-sensitive early errors.
    pub fn scan(&mut self, goal: Goal) -> Result<Token<'a>, Error> {
        let newline = self.skip_trivia()?;
        let input = self.remaining;
        let start = self.position();
        let mut escaped = false;
        let mut legacy = false;
        let mut cooked = Cooked::Defined;
        let kind = match input.chars().next() {
            None => Kind::Eof,
            Some(ch) if matches!(ch, '#' | '\\') || is_identifier_start(ch) => {
                let (kind, name) = if let Some(name) = input.strip_prefix('#') {
                    (Kind::PrivateIdentifier, name)
                } else {
                    (Kind::Identifier, input)
                };
                (self.remaining, escaped) = identifier(name).ok_or(Error::Syntax(start))?;
                kind
            }
            Some(ch)
                if matches!(ch, '\'' | '"' | '`')
                    || (ch == '}'
                        && matches!(goal, Goal::TemplateTail | Goal::RegExpOrTemplateTail)) =>
            {
                let literal =
                    jillclimb_literal::scan(input.into()).map_err(|cause| Error::Literal {
                        offset: start,
                        cause,
                    })?;
                self.remaining = input
                    .get(literal.raw().len()..)
                    .ok_or(Error::Syntax(start))?;
                legacy = literal.legacy();
                if literal.invalid() {
                    cooked = Cooked::Undefined;
                }
                match literal.kind() {
                    jillclimb_literal::Kind::String => Kind::String,
                    jillclimb_literal::Kind::Template => Kind::Template,
                    jillclimb_literal::Kind::TemplateHead => Kind::TemplateHead,
                    jillclimb_literal::Kind::TemplateMiddle => Kind::TemplateMiddle,
                    jillclimb_literal::Kind::TemplateTail => Kind::TemplateTail,
                }
            }
            Some('/') if matches!(goal, Goal::RegExp | Goal::RegExpOrTemplateTail) => {
                self.remaining = regexp(input).ok_or(Error::Syntax(start))?;
                Kind::RegExp
            }
            Some(ch)
                if ch.is_ascii_digit() || matches!(input.as_bytes(), [b'.', b'0'..=b'9', ..]) =>
            {
                let kind;
                (self.remaining, kind, legacy) = numeric(input).ok_or(Error::Syntax(start))?;
                kind
            }
            Some(_) => {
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
            escaped,
            legacy,
            cooked,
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
                let mut chars = body.chars();
                loop {
                    let ch = chars.next().ok_or_else(|| Error::Syntax(self.position()))?;
                    if ch == '*'
                        && let Some(rest) = chars.as_str().strip_prefix('/')
                    {
                        self.remaining = rest;
                        break;
                    }
                    newline |= is_line_terminator(ch);
                }
            } else if input.starts_with("//")
                || (!self.module
                    && (input.starts_with("<!--")
                        || ((initial || newline) && input.starts_with("-->"))))
            {
                self.skip_line();
            } else {
                let mut chars = input.chars();
                match chars.next() {
                    Some(ch) if is_line_terminator(ch) => newline = true,
                    Some(ch) if is_white_space(ch) => {}
                    _ => break,
                }
                self.remaining = chars.as_str();
            }
        }
        Ok(newline)
    }

    fn skip_line(&mut self) {
        self.remaining = self
            .remaining
            .trim_start_matches(|ch| !is_line_terminator(ch));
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
    cooked: Cooked,
}

impl Token<'_> {
    /// An escape makes the cooked template component undefined and requires a tag.
    pub const fn invalid_template(&self) -> bool {
        matches!(self.cooked, Cooked::Undefined)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cooked {
    Defined,
    Undefined,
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
    Literal { offset: usize, cause: LiteralSyntax },
    Unsupported(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (prefix, offset) = match *self {
            Self::Syntax(offset) | Self::Literal { offset, .. } => {
                ("invalid token at byte ", offset)
            }
            Self::Unsupported(offset) => ("unsupported token at byte ", offset),
        };
        f.write_str(prefix)?;
        jillclimb_decimal::write_unsigned(f, offset)?;
        if let Self::Literal { cause, .. } = self {
            write!(f, ": {cause}")?;
        }
        Ok(())
    }
}

impl core::error::Error for Error {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Literal { cause, .. } => Some(cause),
            Self::Syntax(_) | Self::Unsupported(_) => None,
        }
    }
}

/// Decode a previously scanned identifier, including the # of a private name.
pub fn identifier_chars(raw: &str) -> impl Iterator<Item = char> + Clone {
    let mut chars = raw.chars();
    core::iter::from_fn(move || identifier_char(&mut chars))
}

/// Radix and body of a previously scanned number or bigint. Removes the
/// explicit base prefix and bigint suffix, preserving digit separators.
pub fn numeric_parts(raw: &str) -> (LiteralRadix, &str) {
    let raw = raw.strip_suffix('n').unwrap_or(raw);
    let (radix, body) = radix_prefix(raw);
    (legacy_radix(raw).unwrap_or(radix), body)
}

fn identifier(input: &str) -> Option<(&str, bool)> {
    let mut chars = input.chars();
    let mut escaped = input.starts_with('\\');
    if !is_identifier_start(identifier_char(&mut chars)?) {
        return None;
    }
    loop {
        let rest = chars.as_str().trim_start_matches(is_identifier_part);
        if !rest.starts_with('\\') {
            return Some((rest, escaped));
        }
        chars = rest.chars();
        if !is_identifier_part(identifier_char(&mut chars)?) {
            return None;
        }
        escaped = true;
    }
}

/// Consume one character of a previously scanned identifier, including escapes.
pub fn identifier_char(chars: &mut Chars<'_>) -> Option<char> {
    let ch = chars.next()?;
    if ch != '\\' {
        return Some(ch);
    }
    if chars.next()? != 'u' {
        return None;
    }
    jillclimb_literal::unicode_escape(chars)?.scalar()
}

// ECMA-262 §12.9.5 delimits a literal before the separate pattern grammar
// checks its body and flags. Comments starting with // or /* were consumed.
fn regexp(input: &str) -> Option<&str> {
    let mut chars = input.strip_prefix('/')?.chars();
    let mut in_class = false;
    while let Some(ch) = chars.next() {
        match ch {
            '/' if !in_class => return Some(chars.as_str().trim_start_matches(is_identifier_part)),
            '[' => in_class = true,
            ']' => in_class = false,
            '\\' => {
                if is_line_terminator(chars.next()?) {
                    return None;
                }
            }
            ch if is_line_terminator(ch) => return None,
            _ => {}
        }
    }
    None
}

fn numeric(input: &str) -> Option<(&str, Kind, bool)> {
    let (radix, body) = radix_prefix(input);
    let legacy = legacy_radix(input);
    let mut integer = legacy.is_none();
    let mut rest;
    if radix == LiteralRadix::Decimal {
        // A leading zero disallows separators in the integer part. If the
        // whole integer is legacy octal it ends before a property-access dot.
        rest = if input.starts_with('0') {
            input.trim_start_matches(|ch: char| ch.is_ascii_digit())
        } else if input.starts_with('.') {
            input
        } else {
            digits(input, radix)?
        };
        if legacy != Some(LiteralRadix::Octal) {
            if let Some(fraction) = rest.strip_prefix('.') {
                integer = false;
                rest = if fraction.starts_with(|ch: char| ch.is_ascii_digit()) {
                    digits(fraction, radix)?
                } else {
                    fraction
                };
            }
            if let Some(exponent) = rest.strip_prefix(['e', 'E']) {
                integer = false;
                rest = digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent), radix)?;
            }
        }
    } else {
        rest = digits(body, radix)?;
    }
    let kind = if integer && let Some(suffix) = rest.strip_prefix('n') {
        rest = suffix;
        Kind::BigInt
    } else {
        Kind::Number
    };
    // ECMA-262 §12.9.3 forbids a following IdentifierStart or DecimalDigit.
    if rest.starts_with(|ch: char| ch == '\\' || ch.is_ascii_digit() || is_identifier_start(ch)) {
        return None;
    }
    Some((rest, kind, legacy.is_some()))
}

fn radix_prefix(input: &str) -> (LiteralRadix, &str) {
    let mut chars = input.chars();
    if chars.next() == Some('0')
        && let Some(radix) = chars.next().and_then(LiteralRadix::prefix)
    {
        return (radix, chars.as_str());
    }
    (LiteralRadix::Decimal, input)
}

fn legacy_radix(input: &str) -> Option<LiteralRadix> {
    if !matches!(input.as_bytes(), [b'0', b'0'..=b'9', ..]) {
        return None;
    }
    let suffix = input.trim_start_matches(|ch| matches!(ch, '0'..='7'));
    if suffix.starts_with(['8', '9']) {
        Some(LiteralRadix::Decimal)
    } else {
        Some(LiteralRadix::Octal)
    }
}

// Each group between separators must contain at least one digit.
fn digits(mut input: &str, radix: LiteralRadix) -> Option<&str> {
    loop {
        let rest = input.trim_start_matches(|ch| radix.digit(ch).is_some());
        if rest.len() == input.len() {
            return None;
        }
        if let Some(next) = rest.strip_prefix('_') {
            input = next;
        } else {
            return Some(rest);
        }
    }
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
