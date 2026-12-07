//! Replacement references in ECMA-262 §22.1.3.19.1 `GetSubstitution`.

#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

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
        let start = self.at;
        let Some((&unit, tail)) = template.get(start..).and_then(<[u16]>::split_first) else {
            return Ok(None);
        };
        step()?;
        let one = start.saturating_add(1);
        if unit != u16::from(b'$') {
            let mut end = one;
            for &unit in tail {
                if unit == u16::from(b'$') {
                    break;
                }
                step()?;
                end = end.saturating_add(1);
            }
            self.at = end;
            return Ok(Some(Piece::Text(start..end)));
        }
        let tag = tail.first().and_then(|&u| u8::try_from(u).ok());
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
                    let mut close = end;
                    while let Some(&unit) = template.get(close) {
                        step()?;
                        if unit == u16::from(b'>') {
                            self.at = close.saturating_add(1);
                            return Ok(Some(Piece::Named(end..close)));
                        }
                        close = close.saturating_add(1);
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
        Ok(Some(piece))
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
