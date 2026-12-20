//! ECMA-262 string literals and template components over UTF-8 source.
//! Scanning and each pass over the UTF-16 units are linear in token bytes.

#![no_std]

use core::fmt;
use core::str::Chars;

use jillclimb_utf16::{CodePoint, SourceEncoding, SourceText};

/// One complete literal token, including its delimiters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Token<'a> {
    raw: &'a str,
    kind: Kind,
    escapes: Escapes,
    encoding: SourceEncoding,
}

impl<'a> Token<'a> {
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    pub const fn raw(&self) -> &'a str {
        self.raw
    }

    /// A string with a decimal or octal escape forbidden in strict code.
    pub const fn legacy(&self) -> bool {
        matches!(self.escapes, Escapes::Legacy)
    }

    /// A template component with undefined cooked value. Requires a tag.
    pub const fn invalid(&self) -> bool {
        matches!(self.escapes, Escapes::Invalid)
    }

    /// String value or cooked template value, including unpaired surrogates.
    pub fn cooked(&self) -> Option<Units<'a>> {
        if self.invalid() {
            return None;
        }
        Some(self.units(false))
    }

    /// Template raw value. CR and CRLF both become LF, even after a backslash.
    pub fn template_raw(&self) -> Option<Units<'a>> {
        if self.kind == Kind::String {
            return None;
        }
        Some(self.units(true))
    }

    fn units(&self, raw: bool) -> Units<'a> {
        let mut chars = self.raw.chars();
        chars.next();
        chars.next_back();
        if matches!(self.kind, Kind::TemplateHead | Kind::TemplateMiddle) {
            chars.next_back();
        }
        Units {
            chars,
            raw,
            pending: None,
            encoding: self.encoding,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    String,
    Template,
    TemplateHead,
    TemplateMiddle,
    TemplateTail,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Escapes {
    Valid,
    Legacy,
    Invalid,
}

#[derive(Clone, Debug)]
pub struct Units<'a> {
    chars: Chars<'a>,
    raw: bool,
    pending: Option<u16>,
    encoding: SourceEncoding,
}

impl Iterator for Units<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        if let Some(low) = self.pending.take() {
            return Some(low);
        }
        while let Some(c) = self.chars.next() {
            let point = match c {
                '\\' if !self.raw => match escape(&mut self.chars, self.encoding)? {
                    Escape::Continuation => continue,
                    Escape::Point(p) | Escape::Legacy(p) => p,
                },
                '\r' => {
                    eat(&mut self.chars, '\n');
                    '\n'.into()
                }
                _ => self.encoding.point(c),
            };
            let (first, trailing) = point.units();
            self.pending = trailing;
            return Some(first);
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Delimiter,
    Unterminated,
    Escape,
}

impl Error {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Delimiter => "expected a string or template delimiter",
            Self::Unterminated => "unterminated string or template",
            Self::Escape => "invalid string escape",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for Error {}

enum Escape {
    Point(CodePoint),
    Legacy(CodePoint),
    Continuation,
}

/// Scan one token. Pass a leading `}` only in a template substitution tail
/// lexical goal. The parser decides whether a template is tagged and whether
/// a string is in strict code, including a directive prologue.
pub fn scan(text: SourceText<'_>) -> Result<Token<'_>, Error> {
    let SourceText {
        spelling: source,
        encoding,
    } = text;
    let mut chars = source.chars();
    let Some(open @ ('\'' | '"' | '`' | '}')) = chars.next() else {
        return Err(Error::Delimiter);
    };
    let template = matches!(open, '`' | '}');
    let mut escapes = Escapes::Valid;
    let kind = loop {
        match chars.next().ok_or(Error::Unterminated)? {
            '`' if template => {
                break if open == '`' {
                    Kind::Template
                } else {
                    Kind::TemplateTail
                };
            }
            '$' if template && eat(&mut chars, '{') => {
                break if open == '`' {
                    Kind::TemplateHead
                } else {
                    Kind::TemplateMiddle
                };
            }
            c if !template && c == open => break Kind::String,
            '\r' | '\n' if !template => return Err(Error::Unterminated),
            '\\' => match escape(&mut chars, encoding) {
                Some(Escape::Legacy(_)) | None if template => escapes = Escapes::Invalid,
                Some(Escape::Legacy(_)) => escapes = Escapes::Legacy,
                None => return Err(Error::Escape),
                Some(Escape::Point(_) | Escape::Continuation) => {}
            },
            _ => {}
        }
    };
    let end = source
        .len()
        .checked_sub(chars.as_str().len())
        .ok_or(Error::Unterminated)?;
    let raw = source.get(..end).ok_or(Error::Unterminated)?;
    Ok(Token {
        raw,
        kind,
        escapes,
        encoding,
    })
}

/// Decode after the `\u` prefix. Braced escapes, like four-digit escapes,
/// can denote surrogate code points, which are invalid in identifiers.
pub fn unicode_escape(chars: &mut Chars<'_>) -> Option<CodePoint> {
    if !eat(chars, '{') {
        return CodePoint::new(hex(chars, 4)?);
    }
    let mut value = digit(chars, 16)?;
    while let Some(n) = digit(chars, 16) {
        value = (value << 4) | n;
        if value > 0x10_ffff {
            return None;
        }
    }
    CodePoint::new(eat(chars, '}').then_some(value)?)
}

fn escape(chars: &mut Chars<'_>, encoding: SourceEncoding) -> Option<Escape> {
    let point = match chars.next()? {
        '\r' => {
            eat(chars, '\n');
            return Some(Escape::Continuation);
        }
        '\n' | '\u{2028}' | '\u{2029}' => return Some(Escape::Continuation),
        'x' => CodePoint::new(hex(chars, 2)?)?,
        'u' => unicode_escape(chars)?,
        'b' => '\x08'.into(),
        't' => '\t'.into(),
        'n' => '\n'.into(),
        'v' => '\x0b'.into(),
        'f' => '\x0c'.into(),
        'r' => '\r'.into(),
        '0' if !chars.as_str().starts_with(|c: char| c.is_ascii_digit()) => '\0'.into(),
        c @ '0'..='7' => {
            let mut value = c.to_digit(8)?;
            let count = if value < 4 { 2 } else { 1 };
            for _ in 0..count {
                let Some(n) = digit(chars, 8) else { break };
                value = (value << 3) | n;
            }
            return Some(Escape::Legacy(CodePoint::new(value)?));
        }
        c @ ('8' | '9') => return Some(Escape::Legacy(c.into())),
        c => encoding.point(c),
    };
    Some(Escape::Point(point))
}

fn eat(chars: &mut Chars<'_>, expected: char) -> bool {
    if chars.as_str().starts_with(expected) {
        chars.next();
        true
    } else {
        false
    }
}

fn hex(chars: &mut Chars<'_>, count: u8) -> Option<u32> {
    let mut value = 0;
    for _ in 0..count {
        value = (value << 4) | digit(chars, 16)?;
    }
    Some(value)
}

// Leave non-digits for the scanner. An invalid template escape may end
// immediately before a closing backtick or substitution delimiter.
fn digit(chars: &mut Chars<'_>, radix: u32) -> Option<u32> {
    let n = chars.clone().next()?.to_digit(radix)?;
    chars.next();
    Some(n)
}
