//! A merge can write at most one item for each awaited fuel charge.
#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::fmt;

use jillclimb_policy::{Account, Budget, Cancellation, Fault, Stop};
use jillclimb_value::Value;

/// Only the charged operation can write to the metered destination.
pub struct Window<'a, H> {
    cancel: &'a H,
    budget: &'a mut Budget,
    low: &'a mut [Value],
    high: &'a mut [Value],
}

impl<'a, H> Window<'a, H>
where
    H: Cancellation,
{
    pub fn new(
        cancel: &'a H,
        budget: &'a mut Budget,
        values: &'a mut [Value],
        count: usize,
    ) -> Result<Self, SortError> {
        budget.poll(cancel).map_err(SortError::Stopped)?;
        let size = slots(count).ok_or(SortError::Overflow)?;
        let window = values.get_mut(..size).ok_or(SortError::Capacity)?;
        let (low, high) = window
            .split_at_mut_checked(count)
            .ok_or(SortError::Capacity)?;
        Ok(Self {
            cancel,
            budget,
            low,
            high,
        })
    }

    /// Retain the payer and the logical extent across guest comparisons.
    pub fn save(&mut self) -> Result<SavedWindow, SortError> {
        Ok(SavedWindow {
            account: self.budget.account().ok_or(SortError::Overflow)?,
            count: self.low.len(),
        })
    }

    pub async fn charge(&mut self, upper: bool) -> Result<Advance<'_, H>, SortError> {
        self.budget
            .fuel(self.cancel, 1)
            .await
            .map_err(SortError::Stopped)?;
        let (source, dest) = if upper {
            (&*self.high, &mut *self.low)
        } else {
            (&*self.low, &mut *self.high)
        };
        Ok(Advance {
            cancel: self.cancel,
            budget: self.budget,
            source,
            dest,
        })
    }
}

/// A comparator can release every borrow and move the frame or the meter.
/// Reopening checks its payer and extent. The caller supplies the original
/// frame's registers, whose contents may survive relocation.
#[derive(Clone, Copy, Debug)]
pub struct SavedWindow {
    account: Account,
    count: usize,
}

impl SavedWindow {
    pub const fn count(self) -> usize {
        self.count
    }

    pub fn open<'a, H>(
        self,
        cancel: &'a H,
        budget: &'a mut Budget,
        values: &'a mut [Value],
    ) -> Result<Window<'a, H>, SortError>
    where
        H: Cancellation,
    {
        self.account
            .check::<core::convert::Infallible>(budget)
            .map_err(|_| SortError::InvalidCursor)?;
        Window::new(cancel, budget, values, self.count)
    }
}

pub struct Advance<'a, H> {
    cancel: &'a H,
    budget: &'a mut Budget,
    source: &'a [Value],
    dest: &'a mut [Value],
}

impl<H> Advance<'_, H>
where
    H: Cancellation,
{
    pub const fn source(&self) -> &[Value] {
        self.source
    }

    /// Consume this charge by moving one of the original run's items.
    pub fn copy(self, next: usize, from: usize) -> Result<(), SortError> {
        let value = *self.source.get(from).ok_or(SortError::InvalidCursor)?;
        let dest = self.dest.get_mut(next).ok_or(SortError::InvalidCursor)?;
        self.budget.poll(self.cancel).map_err(SortError::Stopped)?;
        *dest = value;
        Ok(())
    }
}

/// A merge may wait for fuel but cannot produce a guest exception.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortError {
    Capacity,
    Overflow,
    InvalidCursor,
    Stopped(Stop),
}

impl<E> From<SortError> for Fault<E> {
    fn from(error: SortError) -> Self {
        match error {
            SortError::Capacity => Self::Capacity,
            SortError::Overflow => Self::Overflow,
            SortError::InvalidCursor => Self::InvalidState,
            SortError::Stopped(stop) => stop.fault(),
        }
    }
}

impl fmt::Display for SortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Capacity => f.write_str("sort workspace too short"),
            Self::Overflow => f.write_str("sort workspace size overflow"),
            Self::InvalidCursor => f.write_str("invalid merge cursor"),
            Self::Stopped(stop) => stop.fmt(f),
        }
    }
}

impl Error for SortError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Stopped(stop) => Some(stop),
            Self::Capacity | Self::Overflow | Self::InvalidCursor => None,
        }
    }
}

/// Input and output alternate between two adjacent regions of equal size.
pub const fn slots(count: usize) -> Option<usize> {
    if count < 2 {
        Some(count)
    } else {
        count.checked_mul(2)
    }
}
