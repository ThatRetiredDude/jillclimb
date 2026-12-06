//! Read-only operations on ECMAScript strings after argument coercion.

#![forbid(unsafe_code)]
#![no_std]

use core::ops::Range;

use character::{is_line_terminator, is_white_space};
use utf16::CodePoint;

/// A view of a string indexed by UTF-16 code units. Signed arguments have
/// already undergone `ToIntegerOrInfinity` with saturation to the i64 range.
/// Either extreme is beyond the maximum ECMAScript string length.
#[derive(Clone, Copy)]
pub struct Text<'a>(&'a [u16]);

impl<'a> Text<'a> {
    pub const fn new(units: &'a [u16]) -> Self {
        Self(units)
    }

    pub fn at(self, index: i64) -> Option<u16> {
        self.0.get(self.relative(index)?).copied()
    }

    /// Both `charAt` and `charCodeAt` reject negative indices.
    pub fn char_at(self, index: i64) -> Option<u16> {
        self.0.get(usize::try_from(index).ok()?).copied()
    }

    pub fn code_point_at(self, index: i64) -> Option<u32> {
        Some(CodePoint::at(self.0, usize::try_from(index).ok()?)?.value())
    }

    pub fn slice(self, start: i64, end: i64) -> Range<usize> {
        let start = self.clamped_relative(start);
        start..self.clamped_relative(end).max(start)
    }

    pub fn substring(self, start: i64, end: i64) -> Range<usize> {
        let start = self.clamp(start);
        let end = self.clamp(end);
        start.min(end)..start.max(end)
    }

    /// Annex B `substr` takes a length and permits a relative start.
    pub fn substr(self, start: i64, length: i64) -> Range<usize> {
        let start = self.clamped_relative(start);
        start..start.saturating_add(self.clamp(length)).min(self.0.len())
    }

    /// Finds an exact code-unit match. Each comparison consumes a step, even
    /// when a long common prefix has to be examined for many candidate offsets.
    pub fn search<E>(
        self,
        mode: Search,
        needle: &[u16],
        position: i64,
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        let position = self.clamp(position);
        let Some(last) = self.0.len().checked_sub(needle.len()) else {
            return Ok(None);
        };
        let mut candidates = match mode {
            Search::IndexOf => position..=last,
            Search::LastIndexOf => 0..=position.min(last),
            Search::StartsWith => position..=position.min(last),
            Search::EndsWith => {
                let Some(start) = position.checked_sub(needle.len()) else {
                    return Ok(None);
                };
                start..=start
            }
        };
        'candidate: while let Some(offset) = if mode == Search::LastIndexOf {
            candidates.next_back()
        } else {
            candidates.next()
        } {
            let Some(tail) = self.0.get(offset..) else {
                return Ok(None);
            };
            for (actual, expected) in tail.iter().zip(needle) {
                step()?;
                if actual != expected {
                    continue 'candidate;
                }
            }
            return Ok(Some(offset));
        }
        Ok(None)
    }

    /// Trims ECMAScript `WhiteSpace` and `LineTerminator` code points only.
    pub fn trim<E>(
        self,
        mode: Trim,
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Range<usize>, E> {
        let mut start = 0;
        let mut end = self.0.len();
        if mode != Trim::End {
            while let Some(point) = CodePoint::at(self.0, start) {
                step()?;
                if !is_trimmable(point) {
                    break;
                }
                start = start.saturating_add(point.width());
            }
        }
        if mode != Trim::Start {
            while end > start {
                step()?;
                let Some(point) = CodePoint::before(self.0, end) else {
                    break;
                };
                if !is_trimmable(point) {
                    break;
                }
                end = end.saturating_sub(point.width());
            }
        }
        Ok(start..end)
    }

    pub fn is_well_formed<E>(self, mut step: impl FnMut() -> Result<(), E>) -> Result<bool, E> {
        for point in char::decode_utf16(self.0.iter().copied()) {
            step()?;
            if point.is_err() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn relative(self, index: i64) -> Option<usize> {
        if index < 0 {
            self.0
                .len()
                .checked_sub(usize::try_from(index.unsigned_abs()).ok()?)
        } else {
            usize::try_from(index).ok()
        }
    }

    fn clamped_relative(self, index: i64) -> usize {
        if index < 0 {
            self.relative(index).unwrap_or(0)
        } else {
            self.clamp(index)
        }
    }

    fn clamp(self, index: i64) -> usize {
        usize::try_from(index.max(0))
            .unwrap_or(usize::MAX)
            .min(self.0.len())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Search {
    IndexOf,
    LastIndexOf,
    StartsWith,
    EndsWith,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Trim {
    Start,
    End,
    Both,
}

const fn is_trimmable(point: CodePoint) -> bool {
    let Some(scalar) = point.scalar() else {
        return false;
    };
    is_white_space(scalar) || is_line_terminator(scalar)
}
