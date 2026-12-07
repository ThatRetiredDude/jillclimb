//! Date fields captured before any observable argument coercion.

#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

use jillclimb_date::{Time, full_year};

const EPOCH: [f64; 7] = [1970.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];

/// Partial numeric arguments. Month is zero-based. The original fields
/// must survive guest callbacks, including changes to the same receiver.
#[derive(Clone, Copy, Debug)]
pub struct Fields {
    values: [f64; 7],
    setter: Option<Setter>,
    valid: bool,
    next: u8,
}

impl Fields {
    pub const fn construct() -> Self {
        Self {
            values: EPOCH,
            setter: None,
            valid: true,
            next: 0,
        }
    }

    pub fn set(setter: Setter, time: Option<Time>) -> Self {
        let values = if let Some(time) = time {
            let parts = time.components();
            [
                f64::from(parts.year),
                f64::from(parts.month),
                f64::from(parts.day),
                f64::from(parts.hour),
                f64::from(parts.minute),
                f64::from(parts.second),
                f64::from(parts.millisecond),
            ]
        } else {
            EPOCH
        };
        Self {
            values,
            setter: Some(setter),
            valid: time.is_some(),
            next: 0,
        }
    }

    /// Consume one converted argument. The caller supplies undefined for
    /// an absent first argument. Omitted trailing arguments keep defaults.
    pub fn push(&mut self, number: f64, count: usize) -> Option<Update> {
        let range = self.setter.map_or(0..7, Setter::range);
        let target = self.values.get_mut(range)?;
        *target.get_mut(usize::from(self.next))? = number;
        self.next = self.next.checked_add(1)?;
        let next = usize::from(self.next);
        if next < count && next < target.len() {
            return Some(Update::Next(next));
        }
        // Even invalid dates convert all optional arguments. Most setters
        // then leave the slot alone, preserving any guest side effects.
        if !self.valid
            && !matches!(
                self.setter,
                Some(Setter::Time | Setter::Year | Setter::FullYear)
            )
        {
            return Some(Update::Unchanged);
        }
        let [year, month, day, hour, minute, second, millisecond] = self.values;
        let time = if matches!(self.setter, Some(Setter::Time)) {
            Time::clip(year)
        } else {
            let year = if matches!(self.setter, None | Some(Setter::Year)) {
                full_year(year)
            } else {
                year
            };
            Time::make(year, month, day, hour, minute, second, millisecond)
        };
        let number = time.map_or(f64::NAN, Time::number);
        if self.setter.is_some() {
            Some(Update::Set(number))
        } else {
            Some(Update::Construct(number))
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Setter {
    Year,
    FullYear,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    Time,
}

impl Setter {
    const fn range(self) -> Range<usize> {
        match self {
            Self::Time | Self::Year => 0..1,
            Self::FullYear => 0..3,
            Self::Month => 1..3,
            Self::Day => 2..3,
            Self::Hour => 3..7,
            Self::Minute => 4..7,
            Self::Second => 5..7,
            Self::Millisecond => 6..7,
        }
    }
}

pub enum Update {
    Next(usize),
    Unchanged,
    Set(f64),
    Construct(f64),
}
