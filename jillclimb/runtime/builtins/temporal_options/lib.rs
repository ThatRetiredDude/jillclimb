//! Resolve rounding and difference options before performing Temporal arithmetic.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::to_uint32;
use jillclimb_call::ErrorKind;
use jillclimb_duration::{Duration, Unit};
use jillclimb_heap::HeapHost;
use jillclimb_policy::Fault;
use jillclimb_temporal::Slots;
use jillclimb_temporal_math::{MAX_INCREMENT, Rounding, RoundingMode};
use jillclimb_temporal_object::{Class, Context, Error, Instance, Integer};
use jillclimb_temporal_read::{Cast, Request};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Round,
    Since,
    Until,
    Total,
}

/// The VM retains the operands and resolves each property before advancing.
/// Calendar compatibility for a difference is checked before these reads.
#[derive(Clone, Copy, Debug)]
pub struct State {
    op: Operation,
    class: Class,
    cursor: Option<(ObjectId, Field)>,
    largest: Largest,
    smallest: Option<Unit>,
    mode: RoundingMode,
    increment: u32,
}

impl State {
    pub fn new<H>(
        cx: &mut Context<'_, H>,
        op: Operation,
        receiver: Instance,
        options: Value,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let class = receiver.class();
        let mut state = Self {
            op,
            class,
            cursor: None,
            largest: Largest::Unset,
            smallest: None,
            mode: if op == Operation::Round {
                RoundingMode::HalfExpand
            } else {
                RoundingMode::Trunc
            },
            increment: 1,
        };
        if matches!(op, Operation::Round | Operation::Total) {
            if matches!(options, Value::Undefined) {
                return Err(ErrorKind::Type.into());
            }
            // The shorthand uses a null-prototype options object, so
            // none of the other property reads have observable effects.
            if let Value::String(id) = options {
                state.smallest = Some(Unit::parse(cx.heap.string(id)?).ok_or(ErrorKind::Range)?);
                return Ok(state);
            }
        }
        if let Some(object) = jillclimb_temporal_object::options(options)? {
            let first = match op {
                Operation::Total => Field::Relative,
                Operation::Round if class != Class::Duration => Field::Increment,
                Operation::Round | Operation::Since | Operation::Until => Field::Largest,
            };
            state.cursor = Some((object, first));
        }
        Ok(state)
    }

    pub fn next(&self) -> Option<Request> {
        let (object, field) = self.cursor?;
        let (key, cast) = match field {
            Field::Largest => ("largestUnit", Cast::Text),
            Field::Relative => ("relativeTo", Cast::Raw),
            Field::Increment => ("roundingIncrement", Cast::Number),
            Field::Mode => ("roundingMode", Cast::Text),
            Field::Smallest => ("smallestUnit", Cast::Text),
            Field::Unit => ("unit", Cast::Text),
        };
        Some(Request::Property(object, key, cast))
    }

    /// If this returns a relative date operand, the caller must resolve
    /// all of its fields before requesting the next option.
    pub fn accept<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        value: Value,
    ) -> Result<Option<Value>, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let (object, field) = self.cursor.ok_or(Fault::InvalidState)?;
        let mut relative = None;
        if !matches!(value, Value::Undefined) {
            match field {
                Field::Relative => relative = Some(value),
                Field::Increment => {
                    let n = cx.integer(value, Integer::Truncated)?;
                    if !(1.0..=f64::from(MAX_INCREMENT)).contains(&n) {
                        return Err(ErrorKind::Range.into());
                    }
                    self.increment = to_uint32(n);
                }
                Field::Mode => {
                    let Value::String(id) = value else {
                        return Err(Fault::InvalidState.into());
                    };
                    self.mode = RoundingMode::parse(cx.heap.string(id)?).ok_or(ErrorKind::Range)?;
                }
                Field::Largest | Field::Smallest | Field::Unit => {
                    let Value::String(id) = value else {
                        return Err(Fault::InvalidState.into());
                    };
                    let text = cx.heap.string(id)?;
                    if field == Field::Largest && text.iter().copied().eq("auto".encode_utf16()) {
                        self.largest = Largest::Auto;
                    } else {
                        // Reject unknown spellings immediately. The unit
                        // group is checked after all observable reads.
                        let unit = Unit::parse(text).ok_or(ErrorKind::Range)?;
                        if field == Field::Largest {
                            self.largest = Largest::Unit(unit);
                        } else {
                            self.smallest = Some(unit);
                        }
                    }
                }
            }
        }
        self.cursor = field.after(self.op).map(|next| (object, next));
        Ok(relative)
    }

    /// `other` is the matching receiver type for a difference, or the
    /// optional relative date for a duration. The caller owns publication.
    pub fn finish(&self, receiver: Instance, other: Option<Slots>) -> Result<Output, ErrorKind> {
        if self.cursor.is_some() || receiver.class() != self.class {
            return Err(ErrorKind::Type);
        }
        let result = match (self.op, receiver) {
            (Operation::Round, Instance::Value(t)) => {
                let r = self.rounding(self.smallest.ok_or(ErrorKind::Range)?);
                let slots =
                    jillclimb_temporal_relative::round(t.slots(), r).ok_or(ErrorKind::Range)?;
                Instance::new(slots)?
            }
            (Operation::Round, Instance::Duration(d)) => {
                if self.smallest.is_none() && self.largest == Largest::Unset {
                    return Err(ErrorKind::Range);
                }
                let r = self.rounding(self.smallest.unwrap_or(Unit::Nanosecond));
                let largest = self.largest.resolve(d.largest().min(r.unit));
                let d = jillclimb_temporal_relative::round_duration(d, largest, r, other)
                    .ok_or(ErrorKind::Range)?;
                Instance::Duration(d)
            }
            (Operation::Total, Instance::Duration(d)) => {
                let unit = self.smallest.ok_or(ErrorKind::Range)?;
                let value =
                    jillclimb_temporal_relative::total(d, unit, other).ok_or(ErrorKind::Range)?;
                return Ok(Output::Number(value));
            }
            (Operation::Since | Operation::Until, Instance::Value(t)) => {
                let d = self.difference(t.slots(), other.ok_or(ErrorKind::Type)?)?;
                Instance::Duration(d)
            }
            (Operation::Since | Operation::Until, Instance::Duration(_))
            | (Operation::Total, Instance::Value(_)) => return Err(ErrorKind::Type),
        };
        Ok(Output::Instance(result))
    }

    fn difference(&self, start: Slots, end: Slots) -> Result<Duration, ErrorKind> {
        let (largest, smallest) = match start {
            Slots::PlainDate(..) => (Unit::Day, Unit::Day),
            Slots::PlainYearMonth(..) => (Unit::Year, Unit::Month),
            Slots::PlainDateTime(..) => (Unit::Day, Unit::Nanosecond),
            Slots::PlainTime(_) | Slots::ZonedDateTime(..) => (Unit::Hour, Unit::Nanosecond),
            Slots::Instant(_) => (Unit::Second, Unit::Nanosecond),
            Slots::PlainMonthDay(..) => return Err(ErrorKind::Type),
        };
        let r = self.rounding(self.smallest.unwrap_or(smallest));
        let largest = self.largest.resolve(largest.min(r.unit));
        let d = jillclimb_temporal_relative::difference(start, end, largest, r)
            .ok_or(ErrorKind::Range)?;
        Ok(if self.op == Operation::Since {
            d.negated()
        } else {
            d
        })
    }

    fn rounding(&self, unit: Unit) -> Rounding {
        let mode = if self.op == Operation::Since {
            self.mode.negated()
        } else {
            self.mode
        };
        Rounding {
            unit,
            mode,
            increment: self.increment,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Output {
    Instance(Instance),
    Number(f64),
}

/// Duration.round distinguishes a supplied "auto" from an omitted unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Largest {
    Unset,
    Auto,
    Unit(Unit),
}

impl Largest {
    const fn resolve(self, default: Unit) -> Unit {
        match self {
            Self::Unit(unit) => unit,
            Self::Auto | Self::Unset => default,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    Largest,
    Relative,
    Increment,
    Mode,
    Smallest,
    Unit,
}

impl Field {
    fn after(self, op: Operation) -> Option<Self> {
        match self {
            Self::Largest if op == Operation::Round => Some(Self::Relative),
            Self::Relative if op == Operation::Total => Some(Self::Unit),
            Self::Largest | Self::Relative => Some(Self::Increment),
            Self::Increment => Some(Self::Mode),
            Self::Mode => Some(Self::Smallest),
            Self::Smallest | Self::Unit => None,
        }
    }
}
