//! Replacement references in ECMA-262 §22.1.3.19.1 `GetSubstitution`.

#![no_std]

use core::ops::Range;

use jillclimb_policy::{Budget, Fault, Host};

/// Tracks positions without borrowing heap storage while the caller looks up
/// named captures. Each match starts a fresh scan of the replacement template.
#[derive(Clone, Copy, Debug)]
pub struct Template {
    at: usize,
    captures: usize,
    named: bool,
}

impl Template {
    pub const fn new(captures: usize, named: bool) -> Self {
        Self {
            at: 0,
            captures,
            named,
        }
    }

    /// Supply the same immutable UTF-16 text on each call. Resolve each named
    /// capture, including repeated names, exactly once and in encounter order.
    pub fn next<E>(
        &mut self,
        template: &[u16],
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Piece>, E> {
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
    ) -> Result<Option<Piece>, Fault<H::Error>>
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
    fn advance(&mut self, template: &[u16], first: u16, cursor: &mut usize) -> Option<Piece> {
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
            Some(digit @ b'0'..=b'9') => {
                let mut number = usize::from(digit.saturating_sub(b'0'));
                if let Some(&unit) = template.get(end)
                    && let Ok(next @ b'0'..=b'9') = u8::try_from(unit)
                {
                    let second = usize::from(next.saturating_sub(b'0'));
                    let pair = number.saturating_mul(10).saturating_add(second);
                    // An unavailable two-digit index falls back to one digit.
                    if pair <= self.captures {
                        number = pair;
                        end = end.saturating_add(1);
                    }
                }
                if number > 0 && number <= self.captures {
                    Piece::Capture(number)
                } else {
                    Piece::Text(start..end)
                }
            }
            Some(b'<') => {
                if self.named {
                    if *cursor == start {
                        *cursor = end;
                    } else if template.get(*cursor) == Some(&u16::from(b'>')) {
                        self.at = cursor.saturating_add(1);
                        return Some(Piece::Named(end..*cursor));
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
                Piece::Text(start..end)
            }
            _ => {
                end = one;
                Piece::Text(start..end)
            }
        };
        self.at = end;
        Some(piece)
    }
}

/// Both ranges select code units of the replacement template. Capture numbers
/// start at one. A present but undefined capture contributes the empty string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Piece {
    Text(Range<usize>),
    Prefix,
    Match,
    Suffix,
    Capture(usize),
    Named(Range<usize>),
}
