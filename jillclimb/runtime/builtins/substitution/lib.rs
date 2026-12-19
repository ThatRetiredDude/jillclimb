//! Replacement references in ECMA-262 §22.1.3.19.1 `GetSubstitution`.

#![no_std]

use core::convert::Infallible;
use core::num::NonZeroU8;
use core::ops::Range;

use jillclimb_policy::{Budget, Fault, Host};

/// How a template interprets a dollar sign followed by a digit or a
/// left angle bracket. Only the two built-in grammars can create scanners.
pub trait Grammar {
    type Reference;
    fn reference(&mut self, token: Dollar<'_>) -> Option<Piece<Self::Reference>>;
}

/// Tracks positions without borrowing heap storage while the caller looks up
/// named captures. Each match starts a fresh scan of the replacement template.
#[derive(Clone, Copy, Debug)]
pub struct Template<C = Groups> {
    at: usize,
    groups: C,
}

impl Template {
    pub fn new(captures: usize, named: bool) -> Self {
        Self {
            at: 0,
            // Decimal references contain at most two digits. Larger
            // counts are equivalent for both lookup and token boundaries.
            groups: Groups {
                captures: u8::try_from(captures).unwrap_or(u8::MAX),
                named,
            },
        }
    }

    /// String search has no numbered or named references.
    pub const fn plain() -> Template<()> {
        Template { at: 0, groups: () }
    }
}

impl<C: Grammar> Template<C> {
    /// Supply the same immutable UTF-16 text on each call. Resolve each named
    /// capture, including repeated names, exactly once and in encounter order.
    pub fn next<E>(
        &mut self,
        template: &[u16],
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Piece<C::Reference>>, E> {
        let Some(&first) = template.get(self.at) else {
            return Ok(None);
        };
        let mut cursor = self.at;
        loop {
            step()?;
            if let Some(piece) = self.advance(template, first, &mut cursor) {
                return Ok(Some(piece));
            }
        }
    }

    /// Keep lookahead local to the future. A wait inside a run of text or
    /// an unterminated name must not scan its prefix again on resumption.
    pub async fn next_funded<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        template: &[u16],
    ) -> Result<Option<Piece<C::Reference>>, Fault<H::Error>>
    where
        H: Host,
    {
        let Some(&first) = template.get(self.at) else {
            return Ok(None);
        };
        let mut cursor = self.at;
        loop {
            budget.charge_fuel(host, 1).await?;
            if let Some(piece) = self.advance(template, first, &mut cursor) {
                return Ok(Some(piece));
            }
        }
    }

    // Each call consumes one metered unit. Commit the template position
    // only after the full piece is known, so a failed step is atomic.
    fn advance(
        &mut self,
        template: &[u16],
        first: u16,
        cursor: &mut usize,
    ) -> Option<Piece<C::Reference>> {
        let start = self.at;
        if first != u16::from(b'$') {
            *cursor = cursor.saturating_add(1);
            if template.get(*cursor).is_some_and(|&u| u != u16::from(b'$')) {
                return None;
            }
            self.at = *cursor;
            return Some(Piece::Text(start..*cursor));
        }
        let one = start.saturating_add(1);
        let tag = template.get(one).and_then(|&u| u8::try_from(u).ok());
        let mut end = one.saturating_add(1);
        let piece = match tag {
            Some(b'$') => Piece::Text(start..one),
            Some(b'`') => Piece::Prefix,
            Some(b'&') => Piece::Match,
            Some(b'\'') => Piece::Suffix,
            Some(tag @ (b'0'..=b'9' | b'<')) => self.groups.reference(Dollar {
                template,
                tag,
                start,
                end: &mut end,
                cursor,
            })?,
            _ => {
                end = one;
                Piece::Text(start..end)
            }
        };
        self.at = end;
        Some(piece)
    }
}

/// The reference payload is uninhabited for plain string search.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Piece<R = Reference> {
    Text(Range<usize>),
    Prefix,
    Match,
    Suffix,
    Capture(R),
}

/// Numbered references select one of the first 99 groups. Named references
/// select a range of template code units, even for repeated or empty names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reference {
    Numbered(GroupNumber),
    Named(Range<usize>),
}

/// Only the template scanner can issue a one- or two-digit group reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroupNumber(NonZeroU8);

impl GroupNumber {
    /// Matcher group zero denotes the whole match.
    pub fn ordinal(self) -> u32 {
        u32::from(self.0.get())
    }

    /// Saved capture pairs start with group one at offset zero.
    pub fn index(self) -> usize {
        usize::from(self.0.get().saturating_sub(1))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Groups {
    captures: u8,
    named: bool,
}

impl Grammar for Groups {
    type Reference = Reference;

    fn reference(&mut self, token: Dollar<'_>) -> Option<Piece> {
        let Dollar {
            template,
            tag,
            start,
            end,
            cursor,
        } = token;
        if tag != b'<' {
            if let Some(number) = number(template, tag, end, self.captures) {
                return Some(Piece::Capture(Reference::Numbered(GroupNumber(number))));
            }
        } else if self.named {
            if *cursor == start {
                *cursor = *end;
            } else if template.get(*cursor) == Some(&u16::from(b'>')) {
                let name = *end..*cursor;
                *end = cursor.saturating_add(1);
                return Some(Piece::Capture(Reference::Named(name)));
            } else {
                *cursor = cursor.saturating_add(1);
            }
            if *cursor < template.len() {
                return None;
            }
            // No later "$<" can close either. Still interpret other
            // dollar references in the suffix.
            self.named = false;
        }
        Some(Piece::Text(start..*end))
    }
}

impl Grammar for () {
    type Reference = Infallible;

    fn reference(&mut self, token: Dollar<'_>) -> Option<Piece<Infallible>> {
        let Dollar {
            template,
            tag,
            start,
            end,
            ..
        } = token;
        if tag != b'<' {
            // Retain the same literal boundaries and fuel charge for $00.
            number(template, tag, end, 0);
        }
        Some(Piece::Text(start..*end))
    }
}

/// A single metered step in a possible capture reference. Only the
/// scanner can construct this cursor after recognizing the leading tag.
pub struct Dollar<'a> {
    template: &'a [u16],
    tag: u8,
    start: usize,
    end: &'a mut usize,
    cursor: &'a mut usize,
}

fn number(template: &[u16], digit: u8, end: &mut usize, count: u8) -> Option<NonZeroU8> {
    let mut number = digit.saturating_sub(b'0');
    if let Some(&unit) = template.get(*end)
        && let Ok(next @ b'0'..=b'9') = u8::try_from(unit)
    {
        let second = next.saturating_sub(b'0');
        let pair = number.saturating_mul(10).saturating_add(second);
        // An unavailable two-digit index falls back to one digit.
        if pair <= count {
            number = pair;
            *end = end.saturating_add(1);
        }
    }
    NonZeroU8::new(number).filter(|n| n.get() <= count)
}
