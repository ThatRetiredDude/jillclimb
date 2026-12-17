//! Read-only operations on ECMAScript strings after argument coercion.

#![no_std]

use core::ops::{Range, RangeInclusive};
use core::pin::pin;

use jillclimb_character::{is_line_terminator, is_white_space};
use jillclimb_length::{absolute_index, clamped_index};
use jillclimb_policy::{Budget, Host, Stop};
use jillclimb_utf16::CodePoint;

/// Admit the next code point without losing the scan position on a fuel wait.
pub trait Work<E> {
    fn step(&mut self) -> impl Future<Output = Result<(), E>> + Send;
}

impl<E, F> Work<E> for F
where
    F: FnMut() -> Result<(), E> + Send,
{
    async fn step(&mut self) -> Result<(), E> {
        self()
    }
}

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
        self.0.get(absolute_index(index, self.0.len())?).copied()
    }

    /// Both `charAt` and `charCodeAt` reject negative indices.
    pub fn char_at(self, index: i64) -> Option<u16> {
        self.0.get(usize::try_from(index).ok()?).copied()
    }

    pub fn code_point_at(self, index: i64) -> Option<u32> {
        Some(CodePoint::at(self.0, usize::try_from(index).ok()?)?.value())
    }

    pub fn slice(self, start: i64, end: i64) -> Range<usize> {
        let start = clamped_index(start, self.0.len());
        start..clamped_index(end, self.0.len()).max(start)
    }

    pub fn substring(self, start: i64, end: i64) -> Range<usize> {
        let start = self.clamp(start);
        let end = self.clamp(end);
        start.min(end)..start.max(end)
    }

    /// Annex B `substr` takes a length and permits a relative start.
    pub fn substr(self, start: i64, length: i64) -> Range<usize> {
        let start = clamped_index(start, self.0.len());
        start..start.saturating_add(self.clamp(length)).min(self.0.len())
    }

    /// Finds an exact code-unit match. Each comparison consumes a step, even
    /// when a long common prefix has to be examined for many candidate offsets.
    pub fn search<E>(
        self,
        mode: Search,
        needle: &[u16],
        position: i64,
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        let Some(mut cursor) = self.cursor(mode, needle, position) else {
            return Ok(None);
        };
        cursor.run(step)
    }

    /// Grant each comparison before reading the next code unit. A long
    /// matching prefix can span several grants, even for a single candidate.
    pub async fn find<H>(
        self,
        mode: Search,
        needle: &[u16],
        position: i64,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Option<usize>, Stop>
    where
        H: Host,
    {
        let Some(mut cursor) = self.cursor(mode, needle, position) else {
            return Ok(None);
        };
        loop {
            match cursor.run(|| match budget.try_fuel(host) {
                Ok(true) => Ok(()),
                Ok(false) => Err(Interrupt::Refill),
                Err(stop) => Err(Interrupt::Stop(stop)),
            }) {
                Ok(found) => return Ok(found),
                Err(Interrupt::Refill) => pin!(budget.admit_fuel(host, 1)).await?,
                Err(Interrupt::Stop(stop)) => return Err(stop),
            }
        }
    }

    fn cursor<'n>(self, mode: Search, needle: &'n [u16], position: i64) -> Option<Cursor<'a, 'n>> {
        let position = self.clamp(position);
        let last = self.0.len().checked_sub(needle.len())?;
        let candidates = match mode {
            Search::IndexOf => position..=last,
            Search::LastIndexOf => 0..=position.min(last),
            Search::StartsWith => position..=position.min(last),
            Search::EndsWith => {
                let start = position.checked_sub(needle.len())?;
                start..=start
            }
        };
        Some(Cursor {
            candidates,
            reverse: mode == Search::LastIndexOf,
            input: self.0,
            needle,
            pending: None,
        })
    }

    /// Trims ECMAScript `WhiteSpace` and `LineTerminator` code points only.
    pub async fn trim<E>(self, mode: Trim, mut work: impl Work<E>) -> Result<Range<usize>, E> {
        let mut start = 0;
        let mut end = self.0.len();
        if mode != Trim::End {
            while let Some(point) = CodePoint::at(self.0, start) {
                work.step().await?;
                if !is_trimmable(point) {
                    break;
                }
                start = start.saturating_add(point.width());
            }
        }
        if mode != Trim::Start {
            while end > start {
                work.step().await?;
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

    pub async fn is_well_formed<E>(self, mut work: impl Work<E>) -> Result<bool, E> {
        for point in char::decode_utf16(self.0.iter().copied()) {
            work.step().await?;
            if point.is_err() {
                return Ok(false);
            }
        }
        Ok(true)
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

struct Cursor<'a, 'n> {
    candidates: RangeInclusive<usize>,
    reverse: bool,
    input: &'a [u16],
    needle: &'n [u16],
    pending: Option<(usize, usize)>,
}

impl Cursor<'_, '_> {
    fn run<E>(&mut self, mut step: impl FnMut() -> Result<(), E>) -> Result<Option<usize>, E> {
        'candidate: loop {
            let (offset, skip) = if let Some(pair) = self.pending.take() {
                pair
            } else {
                let next = if self.reverse {
                    self.candidates.next_back()
                } else {
                    self.candidates.next()
                };
                let Some(offset) = next else { return Ok(None) };
                (offset, 0)
            };
            let Some(tail) = self.input.get(offset..) else {
                return Ok(None);
            };
            let Some((tail, needle)) = tail.get(skip..).zip(self.needle.get(skip..)) else {
                return Ok(None);
            };
            for (index, (actual, expected)) in
                (skip..self.needle.len()).zip(tail.iter().zip(needle))
            {
                if let Err(error) = step() {
                    self.pending = Some((offset, index));
                    return Err(error);
                }
                if actual != expected {
                    continue 'candidate;
                }
            }
            return Ok(Some(offset));
        }
    }
}

enum Interrupt {
    Refill,
    Stop(Stop),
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
