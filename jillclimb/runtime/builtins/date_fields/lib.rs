//! Date fields captured before any observable argument coercion.

#![no_std]

use jillclimb_date::{Time, full_year};
use jillclimb_value::{ObjectId, Value};

const EPOCH: [f64; 7] = midnight(1970.0, 0.0, 1.0);

/// Partial numeric arguments. Month is zero-based. The original fields
/// must survive guest callbacks, including changes to the same receiver.
#[derive(Clone, Copy, Debug)]
pub struct Fields<D> {
    operation: Operation<D>,
    phase: Phase,
}

// A constructor can have six operands left, but needs no saved Date
// defaults. The hour is overwritten before the last three are read.
#[derive(Clone, Copy, Debug)]
enum Phase {
    Year([Option<Value>; 6]),
    Month(f64, [Option<Value>; 5]),
    Day(f64, f64, [Option<Value>; 4]),
    Hour([f64; 6], [Option<Value>; 3]),
    Field(Setter, [f64; 7], [Option<Value>; 2]),
}

impl<D: Copy> Fields<D> {
    pub fn construct(target: ObjectId, args: &[Value]) -> Self {
        Self {
            operation: Operation::Construct(target),
            ..Self::utc(args)
        }
    }

    pub fn utc(args: &[Value]) -> Self {
        Self {
            operation: Operation::Utc,
            phase: Phase::Year(later(args)),
        }
    }

    pub fn set(receiver: D, setter: Setter, time: Option<Time>, args: &[Value]) -> Self {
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
        // Even invalid dates coerce optional arguments. Only setters that
        // can revive the date may then overwrite a reentrant update.
        let operation =
            if time.is_some() || matches!(setter, Setter::Time | Setter::Year | Setter::FullYear) {
                Operation::Set(receiver)
            } else {
                Operation::Unchanged
            };
        Self {
            operation,
            phase: if matches!(setter, Setter::Hour) {
                let [y, m, d, _, min, sec, ms] = values;
                Phase::Hour([y, m, d, min, sec, ms], later(args))
            } else {
                Phase::Field(setter, values, later(args))
            },
        }
    }

    /// The caller supplies undefined for an absent first argument. Only a
    /// supplied trailing argument advances the continuation to another field.
    pub fn push(mut self, number: f64) -> Update<D> {
        let (current, mut values, later) = match self.phase {
            Phase::Year([Some(month), rest @ ..]) => {
                self.phase = Phase::Month(number, rest);
                return Update::Next(self, month);
            }
            Phase::Month(year, [Some(day), rest @ ..]) => {
                self.phase = Phase::Day(year, number, rest);
                return Update::Next(self, day);
            }
            Phase::Day(year, month, [Some(hour), rest @ ..]) => {
                self.phase = Phase::Hour([year, month, number, 0.0, 0.0, 0.0], rest);
                return Update::Next(self, hour);
            }
            Phase::Hour([y, m, d, min, sec, ms], later) => {
                (Setter::Hour, [y, m, d, 0.0, min, sec, ms], later)
            }
            Phase::Year(_) => (Setter::FullYear, EPOCH, [None; 3]),
            Phase::Month(year, _) => (Setter::Month, midnight(year, 0.0, 1.0), [None; 3]),
            Phase::Day(year, month, _) => (Setter::Day, midnight(year, month, 1.0), [None; 3]),
            Phase::Field(current, values, [a, b]) => (current, values, [a, b, None]),
        };
        let [year, month, day, hour, minute, second, millisecond] = &mut values;
        let constructing = matches!(self.operation, Operation::Utc | Operation::Construct(_));
        let (field, next) = match current {
            Setter::Time => return self.operation.finish(Time::clip(number)),
            Setter::Year => (year, None),
            Setter::FullYear => (year, Some(Setter::Month)),
            Setter::Month => (month, Some(Setter::Day)),
            Setter::Day => (day, None),
            Setter::Hour => (hour, Some(Setter::Minute)),
            Setter::Minute => (minute, Some(Setter::Second)),
            Setter::Second => (second, Some(Setter::Millisecond)),
            Setter::Millisecond => (millisecond, None),
        };
        *field = number;
        if let (Some(next), [Some(arg), b, c]) = (next, later) {
            self.phase = Phase::Field(next, values, [b, c]);
            return Update::Next(self, arg);
        }
        if matches!(self.operation, Operation::Unchanged) {
            return Update::Return(None);
        }
        let [year, month, day, hour, minute, second, millisecond] = values;
        let year = if constructing || matches!(current, Setter::Year) {
            full_year(year)
        } else {
            year
        };
        self.operation.finish(Time::make(
            year,
            month,
            day,
            hour,
            minute,
            second,
            millisecond,
        ))
    }
}

#[derive(Clone, Copy, Debug)]
enum Operation<D> {
    Construct(ObjectId),
    Utc,
    Set(D),
    Unchanged,
}

impl<D: Copy> Operation<D> {
    const fn finish(self, time: Option<Time>) -> Update<D> {
        match self {
            Self::Construct(target) => Update::Construct(target, time),
            Self::Utc => Update::Return(time),
            Self::Set(receiver) => Update::Set(receiver, time),
            Self::Unchanged => Update::Return(None),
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

pub enum Update<D> {
    Next(Fields<D>, Value),
    Return(Option<Time>),
    Set(D, Option<Time>),
    Construct(ObjectId, Option<Time>),
}

const fn midnight(year: f64, month: f64, day: f64) -> [f64; 7] {
    [year, month, day, 0.0, 0.0, 0.0, 0.0]
}

// Date.UTC and new Date take up to seven fields. Missing trailing
// arguments preserve defaults, while explicit undefined is coerced.
fn later<const N: usize>(args: &[Value]) -> [Option<Value>; N] {
    let mut tail = args.iter().skip(1);
    core::array::from_fn(|_| tail.next().copied())
}
