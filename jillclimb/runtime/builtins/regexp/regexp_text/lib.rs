//! Tokens in ECMAScript `RegExp` patterns, including the Annex B BMP grammar.

#![no_std]

use core::error;
use core::fmt;
use core::num::NonZeroU32;

use jillclimb_utf16::{SourceText, SourceUnits};

const INDICES: u8 = 1;
const GLOBAL: u8 = 2;
const IGNORE_CASE: u8 = 4;
const MULTILINE: u8 = 8;
const DOT_ALL: u8 = 16;
const UNICODE: u8 = 32;
const UNICODE_SETS: u8 = 64;
const STICKY: u8 = 128;

/// Nonempty pattern spelling and checked flags of a lexically complete
/// literal. `RegExp` grammar validation still belongs to the pattern parser.
pub struct Literal<'a> {
    pattern: SourceText<'a>,
    letters: &'a str,
    flags: Flags,
}

impl<'a> Literal<'a> {
    pub fn read(text: SourceText<'a>) -> Option<Self> {
        Self::checked(text).ok()
    }

    fn checked(text: SourceText<'a>) -> Result<Self, Syntax> {
        let body = text.spelling.strip_prefix('/').ok_or(Syntax::Pattern)?;
        let mut flags = Flags::default();
        // Reject invalid flags immediately, including a duplicate or the
        // ninth flag. Even an unterminated input entails bounded scanning.
        for (i, byte) in body.bytes().enumerate().rev() {
            if byte == b'/' {
                let pattern = body.get(..i).ok_or(Syntax::Pattern)?;
                if pattern.is_empty() {
                    return Err(Syntax::Pattern);
                }
                return Ok(Self {
                    pattern: text.encoding.text(pattern),
                    letters: body
                        .get(i..)
                        .and_then(|letters| letters.strip_prefix('/'))
                        .ok_or(Syntax::Pattern)?,
                    flags,
                });
            }
            flags.add(byte).ok_or(Syntax::Flags)?;
        }
        Err(Syntax::Pattern)
    }

    pub fn pattern(&self) -> SourceUnits<'a> {
        self.pattern.units()
    }

    /// Keep the source order when emitting the flag string.
    pub fn letters(&self) -> impl Iterator<Item = u16> + Clone + 'a {
        self.letters.encode_utf16()
    }
}

/// A valid set of `RegExp` flags. U and V modes are mutually exclusive.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Flags(u8);

impl Flags {
    pub fn parse(units: &[u16]) -> Option<Self> {
        let mut flags = Self::default();
        for unit in units {
            flags.add(u8::try_from(*unit).ok()?)?;
        }
        Some(flags)
    }

    pub const fn indices(self) -> bool {
        self.0 & INDICES != 0
    }

    pub const fn global(self) -> bool {
        self.0 & GLOBAL != 0
    }

    pub const fn ignore_case(self) -> bool {
        self.0 & IGNORE_CASE != 0
    }

    pub const fn multiline(self) -> bool {
        self.0 & MULTILINE != 0
    }

    pub const fn dot_all(self) -> bool {
        self.0 & DOT_ALL != 0
    }

    pub const fn unicode(self) -> bool {
        self.0 & UNICODE != 0
    }

    pub const fn unicode_sets(self) -> bool {
        self.0 & UNICODE_SETS != 0
    }

    pub const fn full_unicode(self) -> bool {
        self.0 & (UNICODE | UNICODE_SETS) != 0
    }

    pub const fn sticky(self) -> bool {
        self.0 & STICKY != 0
    }

    const fn add(&mut self, flag: u8) -> Option<()> {
        let mask = match flag {
            b'd' => INDICES,
            b'g' => GLOBAL,
            b'i' => IGNORE_CASE,
            b'm' => MULTILINE,
            b's' => DOT_ALL,
            b'u' if !self.unicode_sets() => UNICODE,
            b'v' if !self.unicode() => UNICODE_SETS,
            b'y' => STICKY,
            _ => return None,
        };
        if self.0 & mask != 0 {
            return None;
        }
        self.0 |= mask;
        Some(())
    }
}

/// One-based group number. Zero in a match result means the whole
/// match and cannot address a group or occur in a backreference.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct CaptureNumber(NonZeroU32);

impl CaptureNumber {
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    pub fn new(number: u32) -> Option<Self> {
        NonZeroU32::new(number).map(Self)
    }

    pub const fn get(self) -> u32 {
        self.0.get()
    }

    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    pub fn index(self) -> Option<usize> {
        usize::try_from(self.get().saturating_sub(1)).ok()
    }
}

/// Both `RegExp` literals and constructor arguments denote UTF-16 strings.
#[derive(Clone)]
pub struct Cursor<'a> {
    rest: Source<'a>,
    head: Option<u16>,
}

impl<'a> Cursor<'a> {
    pub fn pattern(units: &'a [u16]) -> Self {
        Self::new(Source::Units(units))
    }

    /// Read packed UTF-16 pool entries without assuming alignment or
    /// allocating a second copy of an untrusted pattern.
    pub fn encoded(bytes: &'a [u8], letters: &[u8]) -> Option<(Self, Flags)> {
        let (units, tail) = bytes.as_chunks::<2>();
        let (letters, end) = letters.as_chunks::<2>();
        if units.is_empty() || !tail.is_empty() || !end.is_empty() {
            return None;
        }
        let mut flags = Flags::default();
        for &unit in letters {
            flags.add(u8::try_from(u16::from_le_bytes(unit)).ok()?)?;
        }
        Some((Self::new(Source::Encoded(units)), flags))
    }

    /// Expects one lexically complete `RegularExpressionLiteral`.
    pub fn literal(text: impl Into<SourceText<'a>>) -> Option<(Self, Flags)> {
        Self::checked_literal(text).ok()
    }

    pub fn checked_literal(text: impl Into<SourceText<'a>>) -> Result<(Self, Flags), Syntax> {
        let literal = Literal::checked(text.into())?;
        Ok((Self::new(Source::Literal(literal.pattern())), literal.flags))
    }

    fn new(rest: Source<'a>) -> Self {
        let mut cursor = Self { rest, head: None };
        cursor.advance();
        cursor
    }

    pub const fn done(&self) -> bool {
        self.head.is_none()
    }

    /// Inspect an ASCII token without converting a lone surrogate to U+FFFD.
    pub fn ascii(&self) -> Option<u8> {
        let byte = u8::try_from(self.head?).ok()?;
        byte.is_ascii().then_some(byte)
    }

    pub fn advance(&mut self) {
        self.head = match &mut self.rest {
            Source::Units(units) => {
                if let Some((&first, rest)) = units.split_first() {
                    *units = rest;
                    Some(first)
                } else {
                    None
                }
            }
            Source::Encoded(units) => {
                if let Some((&first, rest)) = units.split_first() {
                    *units = rest;
                    Some(u16::from_le_bytes(first))
                } else {
                    None
                }
            }
            Source::Literal(units) => units.next(),
        };
    }

    pub fn eat(&mut self, ascii: u8) -> bool {
        if self.head != Some(u16::from(ascii)) {
            return false;
        }
        self.advance();
        true
    }

    pub fn point(&mut self, unicode: bool) -> Option<u32> {
        let first = self.head?;
        self.advance();
        if unicode && let Some(pair) = self.head.and_then(|last| surrogate_pair(first, last)) {
            self.advance();
            return Some(pair);
        }
        Some(u32::from(first))
    }

    /// Count all captures before parsing escapes. Annex B resolves forward
    /// references and enables named references throughout the pattern.
    pub fn captures<E>(
        mut self,
        flags: Flags,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Captures, Error<E>> {
        let mut state = CaptureScan::default();
        while !self.done() {
            step().map_err(Error::Work)?;
            self.count_unit(flags, &mut state)?;
        }
        Ok(state.captures)
    }

    /// Consume one unit so a runtime caller can park during the prepass.
    pub fn count_unit<E>(&mut self, flags: Flags, state: &mut CaptureScan) -> Result<(), Error<E>> {
        let unit = self.head.ok_or(Error::InvalidState)?;
        let literal = matches!(self.rest, Source::Literal(_) | Source::Encoded(_));
        let ch = self.ascii();
        self.advance();
        if literal && matches!(unit, 10 | 13 | 0x2028 | 0x2029) {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        if state.escaped {
            state.escaped = false;
            return Ok(());
        }
        match ch {
            Some(b'\\') => state.escaped = true,
            Some(b'[') if state.class_depth == 0 || flags.unicode_sets() => {
                state.class_depth = state.class_depth.checked_add(1).ok_or(Error::Overflow)?;
            }
            Some(b']') => state.class_depth = state.class_depth.saturating_sub(1),
            Some(b'/') if literal && state.class_depth == 0 => {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            Some(b'(') if state.class_depth == 0 => {
                let mut after = self.clone();
                if after.eat(b'?') {
                    if !after.eat(b'<') || matches!(after.ascii(), Some(b'=' | b'!')) {
                        return Ok(());
                    }
                    state.captures.named = true;
                }
                state.captures.count =
                    state.captures.count.checked_add(1).ok_or(Error::Overflow)?;
                if state.captures.count == u32::MAX {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Consume modifiers after "(?". Reject duplicates across both lists.
    pub fn modifiers(&mut self, outer: Flags) -> Option<Flags> {
        let on = self.modifier_list()?;
        let mut off = 0;
        if self.eat(b'-') {
            off = self.modifier_list()?;
            if on | off == 0 || on & off != 0 {
                return None;
            }
        }
        self.eat(b':').then_some(Flags((outer.0 | on) & !off))
    }

    fn modifier_list(&mut self) -> Option<u8> {
        let mut flags = Flags::default();
        while let Some(ch @ (b'i' | b'm' | b's')) = self.ascii() {
            flags.add(ch)?;
            self.advance();
        }
        Some(flags.0)
    }

    pub fn quantifier<E>(
        &mut self,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Quantifier>, Error<E>> {
        let (min, max) = if self.eat(b'*') {
            (0, None)
        } else if self.eat(b'+') {
            (1, None)
        } else if self.eat(b'?') {
            (0, Some(1))
        } else if self.ascii() == Some(b'{') {
            let mut trial = self.clone();
            trial.advance();
            let Some(min) = trial.digits(step)? else {
                return Ok(None);
            };
            let max = if trial.eat(b',') {
                let end = trial.digits(step)?;
                if !trial.eat(b'}') {
                    return Ok(None);
                }
                if let Some(end) = end {
                    if min.exceeds(&end, step)? {
                        return Err(Error::Syntax(Syntax::Quantifier));
                    }
                    Some(end.value)
                } else {
                    None
                }
            } else if trial.eat(b'}') {
                Some(min.value)
            } else {
                return Ok(None);
            };
            *self = trial;
            (min.value, max)
        } else {
            return Ok(None);
        };
        Ok(Some(Quantifier {
            min,
            max,
            lazy: self.eat(b'?'),
        }))
    }

    fn digits<E>(
        &mut self,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Digits<'a>>, Error<E>> {
        if !matches!(self.ascii(), Some(b'0'..=b'9')) {
            return Ok(None);
        }
        while self.eat(b'0') {
            step().map_err(Error::Work)?;
        }
        let first = self.clone();
        let mut len = 0usize;
        let mut value = 0u64;
        while let Some(ch @ b'0'..=b'9') = self.ascii() {
            step().map_err(Error::Work)?;
            self.advance();
            len = len.checked_add(1).ok_or(Error::Overflow)?;
            value = value.saturating_mul(10).saturating_add(u64::from(ch & 15));
        }
        Ok(Some(Digits { first, len, value }))
    }

    /// Parse a single escape after the leading backslash.
    pub fn escape<E>(
        &mut self,
        flags: Flags,
        context: Context,
        captures: Captures,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Escape, Error<E>> {
        let unicode = flags.full_unicode();
        let Some(ch) = self.ascii() else {
            if unicode {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            return self
                .point(false)
                .map(Escape::Point)
                .ok_or(Error::Syntax(Syntax::Pattern));
        };
        if context == Context::Atom && (b'1'..=b'9').contains(&ch) {
            if let Some(n) = self.decimal_reference(captures.count) {
                return Ok(Escape::Backref(n));
            }
            if unicode {
                return Err(Error::Syntax(Syntax::Backreference));
            }
        }
        if ch == b'c' {
            return self
                .control(context, unicode)
                .map(Escape::Point)
                .ok_or(Error::Syntax(Syntax::Pattern));
        }
        self.advance();
        let cp = match ch {
            b'b' if context != Context::Atom => 8,
            b'b' | b'B' if context == Context::Atom => return Ok(Escape::Boundary(ch == b'B')),
            b'd' | b'D' if context != Context::String => return Ok(Escape::Digit(ch == b'D')),
            b's' | b'S' if context != Context::String => return Ok(Escape::Space(ch == b'S')),
            b'w' | b'W' if context != Context::String => return Ok(Escape::Word(ch == b'W')),
            b'p' | b'P' if unicode && context != Context::String => {
                return Ok(Escape::Property(ch == b'P'));
            }
            b'q' if flags.unicode_sets() && context == Context::Class => {
                return Ok(Escape::Strings);
            }
            b'k' if unicode || captures.named => {
                if context != Context::Atom || !self.eat(b'<') {
                    return Err(Error::Syntax(Syntax::Pattern));
                }
                return Ok(Escape::NamedBackref);
            }
            b'f' => 12,
            b'n' => 10,
            b'r' => 13,
            b't' => 9,
            b'v' => 11,
            b'0'..=b'7' if !unicode => self.octal(ch),
            b'0' if !matches!(self.ascii(), Some(b'0'..=b'9')) => 0,
            b'x' => match self.hex(2) {
                Some(value) => u32::from(value),
                None if !unicode => u32::from(ch),
                None => return Err(Error::Syntax(Syntax::Pattern)),
            },
            b'u' => self.unicode_escape(unicode, step)?,
            _ if !unicode
                || b"^$\\.*+?()[]{}|/".contains(&ch)
                || (context != Context::Atom
                    && (ch == b'-'
                        || (flags.unicode_sets() && b"&!#%,:;<=>@\x60~".contains(&ch)))) =>
            {
                u32::from(ch)
            }
            _ => return Err(Error::Syntax(Syntax::Pattern)),
        };
        Ok(Escape::Point(cp))
    }

    /// Read a v-mode unescaped character, rejecting reserved double punctuators.
    pub fn set_character(&mut self) -> Option<u32> {
        let ch = self.ascii();
        let point = self.point(true)?;
        if let Some(ch) = ch
            && (b"()[]{}/-\\|".contains(&ch)
                || (self.ascii() == Some(ch) && b"&!#$%*+,.:;<=>?@^\x60~".contains(&ch)))
        {
            return None;
        }
        Some(point)
    }

    /// `RegExpIdentifierName` uses Unicode escapes even in legacy mode.
    pub fn name_character<E>(
        &mut self,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<char, Error<E>> {
        let mut digits = None;
        loop {
            if let Some(ch) = self.name_step(&mut digits)? {
                return Ok(ch);
            }
            step().map_err(Error::Work)?;
        }
    }

    /// A braced escape can have arbitrarily many leading zeros. Keep
    /// its partial value, consuming just one digit per subsequent step.
    pub fn name_step<E>(&mut self, digits: &mut Option<u32>) -> Result<Option<char>, Error<E>> {
        let cp = if let Some(value) = digits {
            if !self.braced_digit(value)? {
                return Ok(None);
            }
            digits.take().ok_or(Error::InvalidState)?
        } else if self.eat(b'\\') {
            if !self.eat(b'u') {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            if self.eat(b'{') {
                *digits = Some(0);
                return Ok(None);
            }
            self.fixed_escape(true)?
        } else {
            self.point(true).ok_or(Error::Syntax(Syntax::Pattern))?
        };
        char::from_u32(cp)
            .map(Some)
            .ok_or(Error::Syntax(Syntax::Pattern))
    }

    // Called on a non-zero digit. Either consume the complete reference or
    // leave it all for Annex B. At most ten digits can form a capture index.
    fn decimal_reference(&mut self, count: u32) -> Option<CaptureNumber> {
        let mut trial = self.clone();
        let mut index = 0u32;
        while let Some(ch @ b'0'..=b'9') = trial.ascii() {
            index = index.checked_mul(10)?.checked_add(u32::from(ch & 15))?;
            if index > count {
                return None;
            }
            trial.advance();
        }
        let number = CaptureNumber::new(index)?;
        *self = trial;
        Some(number)
    }

    fn control(&mut self, context: Context, unicode: bool) -> Option<u32> {
        let mut trial = self.clone();
        trial.advance();
        if let Some(ch) = trial.ascii()
            && (ch.is_ascii_alphabetic()
                || (!unicode && context == Context::Class && (ch.is_ascii_digit() || ch == b'_')))
        {
            trial.advance();
            *self = trial;
            return Some(u32::from(ch & 31));
        }
        // Annex B matches a bare backslash before the unconsumed 'c'.
        (!unicode).then_some(u32::from(b'\\'))
    }

    fn octal(&mut self, first: u8) -> u32 {
        let mut value = u32::from(first & 7);
        for _ in 0..if first <= b'3' { 2 } else { 1 } {
            let Some(ch @ b'0'..=b'7') = self.ascii() else {
                break;
            };
            value = (value << 3) | u32::from(ch & 7);
            self.advance();
        }
        value
    }

    fn hex(&mut self, count: u8) -> Option<u16> {
        let mut trial = self.clone();
        let mut value = 0u16;
        for _ in 0..count {
            let digit = char::from(trial.ascii()?).to_digit(16)?;
            value = (value << 4) | u16::try_from(digit).ok()?;
            trial.advance();
        }
        *self = trial;
        Some(value)
    }

    fn braced_digit<E>(&mut self, value: &mut u32) -> Result<bool, Error<E>> {
        let ch = self.ascii().ok_or(Error::Syntax(Syntax::Pattern))?;
        let digit = char::from(ch)
            .to_digit(16)
            .ok_or(Error::Syntax(Syntax::Pattern))?;
        *value = (*value << 4) | digit;
        if *value > 0x10_ffff {
            return Err(Error::Syntax(Syntax::Pattern));
        }
        self.advance();
        Ok(self.eat(b'}'))
    }

    fn unicode_escape<E>(
        &mut self,
        unicode: bool,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<u32, Error<E>> {
        if unicode && self.eat(b'{') {
            let mut value = 0u32;
            loop {
                step().map_err(Error::Work)?;
                if self.braced_digit(&mut value)? {
                    return Ok(value);
                }
            }
        }
        self.fixed_escape(unicode)
    }

    fn fixed_escape<E>(&mut self, unicode: bool) -> Result<u32, Error<E>> {
        let Some(first) = self.hex(4) else {
            if unicode {
                return Err(Error::Syntax(Syntax::Pattern));
            }
            return Ok(u32::from(b'u'));
        };
        if unicode && (0xd800..=0xdbff).contains(&first) {
            let mut trial = self.clone();
            if trial.eat(b'\\')
                && trial.eat(b'u')
                && let Some(last) = trial.hex(4)
                && let Some(pair) = surrogate_pair(first, last)
            {
                *self = trial;
                return Ok(pair);
            }
        }
        Ok(u32::from(first))
    }
}

#[derive(Clone)]
enum Source<'a> {
    Units(&'a [u16]),
    Encoded(&'a [[u8; 2]]),
    Literal(SourceUnits<'a>),
}

#[derive(Default)]
pub struct CaptureScan {
    pub captures: Captures,
    class_depth: usize,
    escaped: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Captures {
    pub count: u32,
    pub named: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Context {
    Atom,
    Class,
    String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Escape {
    Point(u32),
    Backref(CaptureNumber),
    NamedBackref,
    Boundary(bool),
    Digit(bool),
    Space(bool),
    Word(bool),
    Property(bool),
    Strings,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Quantifier {
    /// Both bounds saturate at `u64::MAX`, an unreachable repetition count.
    /// Matchers must stop with overflow before completing that many iterations.
    pub min: u64,
    pub max: Option<u64>,
    pub lazy: bool,
}

struct Digits<'a> {
    first: Cursor<'a>,
    len: usize,
    value: u64,
}

impl Digits<'_> {
    /// Compare arbitrarily large decimal bounds exactly for early errors.
    fn exceeds<E>(
        &self,
        other: &Self,
        step: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<bool, Error<E>> {
        if self.value != u64::MAX || other.value != u64::MAX {
            return Ok(self.value > other.value);
        }
        if self.len != other.len {
            return Ok(self.len > other.len);
        }
        let mut left = self.first.clone();
        let mut right = other.first.clone();
        for _ in 0..self.len {
            step().map_err(Error::Work)?;
            if left.head != right.head {
                return Ok(left.head > right.head);
            }
            left.advance();
            right.advance();
        }
        Ok(false)
    }
}

/// Only Syntax is a guest `SyntaxError`. All other errors are terminal faults.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error<E> {
    Syntax(Syntax),
    Capacity,
    Overflow,
    Work(E),
    Unsupported,
    InvalidState,
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(cause) => cause.fmt(f),
            Self::Capacity => f.write_str("insufficient regular expression storage"),
            Self::Overflow => f.write_str("regular expression representation overflow"),
            Self::Work(_) => f.write_str("regular expression processing interrupted"),
            Self::Unsupported => f.write_str("unsupported regular expression operation"),
            Self::InvalidState => f.write_str("invalid regular expression state"),
        }
    }
}

impl<E: error::Error + 'static> error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Work(error) => Some(error),
            Self::Syntax(cause) => Some(cause),
            Self::Capacity | Self::Overflow | Self::Unsupported | Self::InvalidState => None,
        }
    }
}

/// The first syntax failure detected while checking a complete pattern.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Syntax {
    /// A syntax character appeared where the grammar required an atom.
    AtomCharacter,
    /// Reversed bounds, or a malformed braced suffix in Unicode mode.
    Quantifier,
    /// A reference has no corresponding capture in the complete pattern.
    Backreference,
    Flags,
    UnclosedGroup,
    UnmatchedParenthesis,
    UnclosedClass,
    ReversedRange,
    /// Another pattern or flag constraint failed.
    Pattern,
}

impl Syntax {
    /// A static diagnostic that contains no guest text.
    pub const fn message(self) -> &'static str {
        match self {
            Self::AtomCharacter => "invalid atom character",
            Self::Quantifier => "invalid quantifier",
            Self::Backreference => "invalid backreference",
            Self::Flags => "invalid RegExp flags",
            Self::UnclosedGroup => "unterminated RegExp group",
            Self::UnmatchedParenthesis => "unmatched closing parenthesis",
            Self::UnclosedClass => "unterminated character class",
            Self::ReversedRange => "character class range is reversed",
            Self::Pattern => "invalid RegExp pattern or flags",
        }
    }
}

impl fmt::Display for Syntax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl error::Error for Syntax {}

fn surrogate_pair(first: u16, last: u16) -> Option<u32> {
    if !(0xd800..=0xdbff).contains(&first) || !(0xdc00..=0xdfff).contains(&last) {
        return None;
    }
    let value = (u32::from(first & 0x3ff) << 10) | u32::from(last & 0x3ff);
    value.checked_add(0x1_0000)
}
