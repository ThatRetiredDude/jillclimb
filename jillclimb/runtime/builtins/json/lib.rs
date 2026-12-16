//! ECMA-404 JSON syntax over ECMAScript strings. Parent links in the output
//! double as the parse stack. No guest objects are needed to check syntax.

#![no_std]

use core::error::Error;
use core::fmt;
use core::ops::Range;

use jillclimb_utf16::Hex;

/// An initialized parse record may share its slot type with other JSON work.
pub trait Slot<T>: From<Record<T>> {
    fn parsed_mut(&mut self) -> Option<&mut Record<T>>;
}

/// Quoting selected once for the length and output passes of a stringify.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum JsonQuoting {
    /// Well-formed ECMAScript JSON.
    #[default]
    Standard,
    /// Pre-2019 script literals escape line separators and retain lone
    /// UTF-16 surrogates. The result may have no lossless UTF-8 encoding.
    Legacy,
}

/// One value in source order, including overwritten duplicate properties.
/// `T` reserves space beside the parse record for the corresponding guest value.
#[derive(Clone, Copy, Debug, Default)]
pub struct Record<T> {
    member: Member,
    kind: Kind,
    start: usize,
    end: usize,
    pub value: T,
}

impl<T> Record<T> {
    pub const fn member(&self) -> Member {
        self.member
    }

    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Original text, without surrounding whitespace, for number conversion
    /// and for the source property of a reviver's context.
    pub const fn span(&self) -> Range<usize> {
        self.start..self.end
    }
}

impl<T> Slot<T> for Record<T> {
    fn parsed_mut(&mut self) -> Option<&mut Self> {
        Some(self)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Member {
    #[default]
    Root,
    Element {
        parent: usize,
        index: u32,
    },
    Property {
        parent: usize,
        key: Text,
    },
}

impl Member {
    const fn parent(self) -> Option<usize> {
        match self {
            Self::Root => None,
            Self::Element { parent, .. } | Self::Property { parent, .. } => Some(parent),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Kind {
    #[default]
    Null,
    Boolean(bool),
    Number,
    String(Text),
    Array(u32),
    Object,
}

/// Position of the opening quote and number of decoded UTF-16 code units.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Text {
    start: usize,
    units: usize,
}

impl Text {
    pub const fn units(self) -> usize {
        self.units
    }

    /// Write into unpublished scratch storage. Lone surrogates are ordinary
    /// string code units, whether literal or escaped.
    pub fn decode<E>(
        self,
        source: &[u16],
        output: &mut [u16],
        charge: impl FnMut() -> Result<(), E>,
    ) -> Result<(), ParseError<E>> {
        let output = output.get_mut(..self.units).ok_or(ParseError::Capacity)?;
        let mut reader = Reader::new(source, charge);
        reader.at = self.start;
        let text = reader.string(Some(output))?;
        if text != self {
            return Err(ParseError::Capacity);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParseError<E> {
    Syntax(usize),
    Capacity,
    Overflow,
    Interrupted(E),
}

impl<E> fmt::Display for ParseError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(at) => write!(f, "invalid JSON at code unit {at}"),
            Self::Capacity => f.write_str("invalid JSON storage capacity"),
            Self::Overflow => f.write_str("JSON representation overflow"),
            Self::Interrupted(_) => f.write_str("JSON processing interrupted"),
        }
    }
}

impl<E: Error + 'static> Error for ParseError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Interrupted(error) => Some(error),
            Self::Syntax(_) | Self::Capacity | Self::Overflow => None,
        }
    }
}

struct Reader<'a, F> {
    source: &'a [u16],
    at: usize,
    charge: F,
}

impl<'a, E, F: FnMut() -> Result<(), E>> Reader<'a, F> {
    const fn new(source: &'a [u16], charge: F) -> Self {
        Self {
            source,
            at: 0,
            charge,
        }
    }

    fn parse<T>(&mut self, records: &mut [impl Slot<T>]) -> Result<usize, ParseError<E>>
    where
        T: Default,
    {
        let mut parent: Option<usize> = None;
        let mut count = 0usize;
        loop {
            self.space()?;
            let member = if let Some(index) = parent {
                let container = records
                    .get_mut(index)
                    .and_then(Slot::parsed_mut)
                    .ok_or(ParseError::Capacity)?;
                let close = if container.kind == Kind::Object {
                    b'}'
                } else {
                    b']'
                };
                if self.eat(close)? {
                    container.end = self.at;
                    parent = container.member.parent();
                    continue;
                }
                // A comma is required after the first child, including a container.
                if index.checked_add(1) != Some(count) {
                    self.require(b',')?;
                    self.space()?;
                }
                if let Kind::Array(length) = &mut container.kind {
                    let element = Member::Element {
                        parent: index,
                        index: *length,
                    };
                    *length = length.checked_add(1).ok_or(ParseError::Overflow)?;
                    element
                } else {
                    let key = self.string(None)?;
                    self.space()?;
                    self.require(b':')?;
                    self.space()?;
                    Member::Property { parent: index, key }
                }
            } else if count == 0 {
                Member::Root
            } else if self.at == self.source.len() {
                return Ok(count);
            } else {
                return Err(self.invalid());
            };
            let start = self.at;
            let kind = self.value()?;
            if matches!(kind, Kind::Object | Kind::Array(_)) {
                parent = Some(count);
            }
            *records.get_mut(count).ok_or(ParseError::Capacity)? = Record {
                member,
                kind,
                start,
                end: self.at,
                value: T::default(),
            }
            .into();
            count = count.checked_add(1).ok_or(ParseError::Overflow)?;
        }
    }

    fn value(&mut self) -> Result<Kind, ParseError<E>> {
        match self.peek() {
            Some(b'{') => {
                self.read()?;
                Ok(Kind::Object)
            }
            Some(b'[') => {
                self.read()?;
                Ok(Kind::Array(0))
            }
            Some(b'"') => Ok(Kind::String(self.string(None)?)),
            Some(b'n') => self.keyword(b"null", Kind::Null),
            Some(b't') => self.keyword(b"true", Kind::Boolean(true)),
            Some(b'f') => self.keyword(b"false", Kind::Boolean(false)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.invalid()),
        }
    }

    fn keyword(&mut self, word: &[u8], kind: Kind) -> Result<Kind, ParseError<E>> {
        for &byte in word {
            self.require(byte)?;
        }
        Ok(kind)
    }

    fn number(&mut self) -> Result<Kind, ParseError<E>> {
        self.eat(b'-')?;
        if !self.eat(b'0')? {
            self.digits()?;
        }
        if self.eat(b'.')? {
            self.digits()?;
        }
        if self.eat(b'e')? || self.eat(b'E')? {
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.read()?;
            }
            self.digits()?;
        }
        Ok(Kind::Number)
    }

    fn digits(&mut self) -> Result<(), ParseError<E>> {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.read()?;
        }
        if self.at == start {
            return Err(self.invalid());
        }
        Ok(())
    }

    fn string(&mut self, mut output: Option<&mut [u16]>) -> Result<Text, ParseError<E>> {
        let start = self.at;
        self.require(b'"')?;
        let mut units = 0usize;
        while !self.eat(b'"')? {
            let unit = if self.eat(b'\\')? {
                self.escape()?
            } else {
                if matches!(self.peek(), Some(0..=0x1f)) {
                    return Err(self.invalid());
                }
                self.read()?
            };
            if let Some(ref mut output) = output {
                *output.get_mut(units).ok_or(ParseError::Capacity)? = unit;
            }
            units = units.checked_add(1).ok_or(ParseError::Overflow)?;
        }
        Ok(Text { start, units })
    }

    fn escape(&mut self) -> Result<u16, ParseError<E>> {
        let unit = match self.peek() {
            Some(b'"' | b'\\' | b'/') => return self.read(),
            Some(b'b') => 8,
            Some(b'f') => 12,
            Some(b'n') => 10,
            Some(b'r') => 13,
            Some(b't') => 9,
            Some(b'u') => {
                self.read()?;
                let mut value = 0u16;
                for _ in 0..4 {
                    let digit = self
                        .peek()
                        .and_then(|byte| char::from(byte).to_digit(16))
                        .ok_or_else(|| self.invalid())?;
                    self.read()?;
                    value =
                        (value << 4) | u16::try_from(digit).map_err(|_| ParseError::Overflow)?;
                }
                return Ok(value);
            }
            _ => return Err(self.invalid()),
        };
        self.read()?;
        Ok(unit)
    }

    fn space(&mut self) -> Result<(), ParseError<E>> {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.read()?;
        }
        Ok(())
    }

    fn require(&mut self, expected: u8) -> Result<(), ParseError<E>> {
        if self.read()? == u16::from(expected) {
            Ok(())
        } else {
            Err(self.invalid())
        }
    }

    fn eat(&mut self, expected: u8) -> Result<bool, ParseError<E>> {
        if self.peek() == Some(expected) {
            self.read()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn read(&mut self) -> Result<u16, ParseError<E>> {
        let unit = *self.source.get(self.at).ok_or_else(|| self.invalid())?;
        (self.charge)().map_err(ParseError::Interrupted)?;
        self.at = self.at.checked_add(1).ok_or(ParseError::Overflow)?;
        Ok(unit)
    }

    fn peek(&self) -> Option<u8> {
        u8::try_from(*self.source.get(self.at)?).ok()
    }

    const fn invalid(&self) -> ParseError<E> {
        ParseError::Syntax(self.at)
    }
}

/// Count the root, the first value of each nonempty container, and the value
/// after each comma. Delimiter imbalance rejects unfinished nesting before
/// reservation. Matching delimiter types and full grammar are checked by parse.
pub fn measure<E>(
    source: &[u16],
    charge: impl FnMut() -> Result<(), E>,
) -> Result<usize, ParseError<E>> {
    Ok(measure_depth(source, charge)?.0)
}

/// Count records and the greatest number of enclosing containers in
/// the same scan. Quoted brackets never contribute to nesting.
pub fn measure_depth<E>(
    source: &[u16],
    charge: impl FnMut() -> Result<(), E>,
) -> Result<(usize, usize), ParseError<E>> {
    let mut reader = Reader::new(source, charge);
    let mut deepest = 0;
    let mut count = 1usize;
    let mut depth = 0usize;
    reader.space()?;
    if reader.at == source.len() {
        return Err(reader.invalid());
    }
    while reader.at < source.len() {
        match reader.peek() {
            Some(b'"') => {
                reader.string(None)?;
            }
            Some(b'{' | b'[') => {
                reader.read()?;
                reader.space()?;
                depth = depth.checked_add(1).ok_or(ParseError::Overflow)?;
                deepest = deepest.max(depth);
                if !matches!(reader.peek(), Some(b'}' | b']')) {
                    count = count.checked_add(1).ok_or(ParseError::Overflow)?;
                }
            }
            Some(b'}' | b']') => {
                depth = depth.checked_sub(1).ok_or_else(|| reader.invalid())?;
                reader.read()?;
            }
            Some(b',') => {
                if depth == 0 {
                    return Err(reader.invalid());
                }
                reader.read()?;
                count = count.checked_add(1).ok_or(ParseError::Overflow)?;
            }
            _ => {
                reader.read()?;
            }
        }
    }
    if depth != 0 {
        return Err(reader.invalid());
    }
    Ok((count, deepest))
}

/// On error discard the unpublished records. Each consumed input code unit
/// is charged once in each pass, including string decoding.
pub fn parse<T, E>(
    source: &[u16],
    records: &mut [impl Slot<T>],
    charge: impl FnMut() -> Result<(), E>,
) -> Result<usize, ParseError<E>>
where
    T: Default,
{
    Reader::new(source, charge).parse(records)
}

/// Check the primitive, unpadded JSON text required by `JSON.rawJSON`.
/// Number tokens stay in their original spelling, even outside binary64 range.
pub fn raw<E>(source: &[u16], charge: impl FnMut() -> Result<(), E>) -> Result<(), ParseError<E>> {
    let mut reader = Reader::new(source, charge);
    if matches!(reader.value()?, Kind::Object | Kind::Array(_)) || reader.at != source.len() {
        return Err(reader.invalid());
    }
    Ok(())
}

/// ECMA-262 `QuoteJSONString`. Charge each output unit in the supplied sink.
/// All input units produce output, including both halves of a surrogate pair.
pub fn quote<E>(input: &[u16], mut write: impl FnMut(u16) -> Result<(), E>) -> Result<(), E> {
    for unit in quoted(input, JsonQuoting::Standard) {
        write(unit)?;
    }
    Ok(())
}

/// The caller can pause between any two output units, even in an escape.
pub fn quoted(mut input: &[u16], quoting: JsonQuoting) -> impl Iterator<Item = u16> {
    let quote = core::iter::once(u16::from(b'"'));
    let body = core::iter::from_fn(move || {
        let (&unit, rest) = input.split_first()?;
        input = rest;
        if (0xd800..=0xdbff).contains(&unit)
            && let Some((&low @ 0xdc00..=0xdfff, rest)) = input.split_first()
        {
            input = rest;
            return Some([unit, low, 0, 0, 0, 0].into_iter().take(2));
        }
        let escape = match unit {
            8 => b'b',
            9 => b't',
            10 => b'n',
            12 => b'f',
            13 => b'r',
            0x22 => b'"',
            0x5c => b'\\',
            0..=0x1f => b'u',
            0xd800..=0xdfff if quoting == JsonQuoting::Standard => b'u',
            0x2028 | 0x2029 if quoting == JsonQuoting::Legacy => b'u',
            _ => return Some([unit, 0, 0, 0, 0, 0].into_iter().take(1)),
        };
        let slash = u16::from(b'\\');
        let tag = u16::from(escape);
        if escape == b'u' {
            let [a, b, c, d] = Hex::Lower.unit(unit);
            Some([slash, tag, a, b, c, d].into_iter().take(6))
        } else {
            Some([slash, tag, 0, 0, 0, 0].into_iter().take(2))
        }
    });
    quote.clone().chain(body.flatten()).chain(quote)
}
