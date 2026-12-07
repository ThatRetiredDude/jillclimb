//! Static names and method prefixes shared by object and class grammar.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_lexer::Token;
use jillclimb_parse_core::{Error, FunctionKind, Reader};
use jillclimb_syntax::{Kind, Node};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Ordinary,
    Generator,
    Async,
    AsyncGenerator,
    Getter,
    Setter,
}

impl Method {
    pub const fn function(self) -> FunctionKind {
        match self {
            Self::Ordinary => FunctionKind::Normal,
            Self::Generator => FunctionKind::Generator,
            Self::Async => FunctionKind::Async,
            Self::AsyncGenerator => FunctionKind::AsyncGenerator,
            Self::Getter => FunctionKind::Getter,
            Self::Setter => FunctionKind::Setter,
        }
    }

    pub const fn kind(self) -> Kind {
        match self {
            Self::Getter => Kind::Getter,
            Self::Setter => Kind::Setter,
            Self::Ordinary | Self::Generator | Self::Async | Self::AsyncGenerator => Kind::Method,
        }
    }
}

#[derive(Clone)]
enum Units<'a, I> {
    String(jillclimb_literal::Units<'a>),
    Identifier { chars: I, trailing: Option<u16> },
}

impl<I: Iterator<Item = char>> Iterator for Units<'_, I> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        match self {
            Self::String(iter) => iter.next(),
            Self::Identifier { chars, trailing } => {
                if let Some(unit) = trailing.take() {
                    return Some(unit);
                }
                let mut buf = [0; 2];
                let mut units = chars.next()?.encode_utf16(&mut buf).iter().copied();
                let first = units.next();
                *trailing = units.next();
                first
            }
        }
    }
}

/// Decode a lexically validated identifier, private identifier (including '#'),
/// or string literal. Each pass takes work linear in the original byte length.
pub fn units(raw: &str) -> Result<impl Iterator<Item = u16> + Clone, Error> {
    if raw.starts_with(['\'', '"']) {
        let token = jillclimb_literal::scan(raw).map_err(|_| Error::InvalidState)?;
        let cooked = token.cooked().ok_or(Error::InvalidState)?;
        return Ok(Units::String(cooked));
    }
    Ok(Units::Identifier {
        chars: jillclimb_lexer::identifier_chars(raw),
        trailing: None,
    })
}

/// Compare a non-numeric literal name to a reserved name, after escape decoding.
pub fn static_name(source: &str, key: Node, expected: &str) -> Result<bool, Error> {
    if !matches!(
        key.kind,
        Kind::Identifier
            | Kind::BindingIdentifier
            | Kind::PrivateIdentifier
            | Kind::PropertyName
            | Kind::String
    ) {
        return Ok(false);
    }
    let raw = key.token.text(source).ok_or(Error::InvalidState)?;
    Ok(units(raw)?.eq(expected.encode_utf16()))
}

/// Consume the contextual method prefix, if any. Only 'async' restricts line
/// terminators before the next token. Escaped keywords are ordinary names.
pub fn method_prefix(reader: &mut Reader<'_, '_>) -> Result<Method, Error> {
    let first = reader.peek()?.raw;
    let candidate = match first {
        "*" => {
            reader.bump()?;
            return Ok(Method::Generator);
        }
        "async" => Method::Async,
        "get" => Method::Getter,
        "set" => Method::Setter,
        _ => return Ok(Method::Ordinary),
    };
    let next = reader.lookahead()?;
    if candidate == Method::Async {
        if next.newline {
            return Ok(Method::Ordinary);
        }
        if next.raw == "*" {
            reader.bump()?;
            reader.bump()?;
            return Ok(Method::AsyncGenerator);
        }
    }
    if starts_name(next) {
        reader.bump()?;
        Ok(candidate)
    } else {
        Ok(Method::Ordinary)
    }
}

pub fn starts_name(token: Token<'_>) -> bool {
    matches!(
        token.kind,
        jillclimb_lexer::Kind::Identifier
            | jillclimb_lexer::Kind::PrivateIdentifier
            | jillclimb_lexer::Kind::String
            | jillclimb_lexer::Kind::Number
            | jillclimb_lexer::Kind::BigInt
    ) || token.raw == "["
}
