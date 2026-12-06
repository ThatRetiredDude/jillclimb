//! ECMA-402 date-time operands after observable coercion.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::discriminant;

use call::ErrorKind;
use date::{Moment, Time};
use date_style::{Options, Plain, TimeZone};
use temporal::{Calendar, Instant, NS_PER_DAY, Slots, Temporal, Zone};

/// Calendar, field and `TimeClip` checks follow conversion of both endpoints.
#[derive(Clone, Copy, Debug)]
pub enum Operand {
    Number(f64),
    Temporal(Temporal),
}

impl Operand {
    /// Range operands must both be numbers or have the same Temporal brand.
    pub fn same_type(self, other: Self) -> bool {
        match (self, other) {
            (Self::Number(_), Self::Number(_)) => true,
            (Self::Temporal(a), Self::Temporal(b)) => {
                discriminant(&a.slots()) == discriminant(&b.slots())
            }
            (Self::Number(_), Self::Temporal(_)) | (Self::Temporal(_), Self::Number(_)) => false,
        }
    }

    pub fn select(self, options: Options) -> Result<Selection, ErrorKind> {
        match self {
            Self::Number(value) => Ok(Selection {
                moment: Time::clip(value).ok_or(ErrorKind::Range)?.into(),
                options,
            }),
            Self::Temporal(value) => {
                if matches!(value.slots(), Slots::ZonedDateTime(..)) {
                    return Err(ErrorKind::Type);
                }
                Selection::locale(value, options)
            }
        }
    }
}

/// A validated operand and the pattern for its brand.
#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub moment: Moment,
    pub options: Options,
}

impl Selection {
    /// Zoned values are only accepted through their own locale method.
    /// A plain partial date requires an exact calendar match, including ISO.
    pub fn locale(value: Temporal, options: Options) -> Result<Self, ErrorKind> {
        let slots = value.slots();
        if let Some(calendar) = slots.calendar()
            && calendar != options.settings().calendar
            && (calendar != Calendar::Iso
                || matches!(slots, Slots::PlainYearMonth(..) | Slots::PlainMonthDay(..)))
        {
            return Err(ErrorKind::Range);
        }

        // Date-only values use noon. PlainTime uses the Unix epoch day.
        let noon = NS_PER_DAY.div_euclid(2);
        let (kind, day, nanos) = match slots {
            Slots::Instant(instant) => return Self::instant(instant, options.instant(None)),
            Slots::ZonedDateTime(instant, zone, _) => {
                let zone = formatter_zone(zone).ok_or(ErrorKind::Range)?;
                return Self::instant(instant, options.instant(Some(zone)));
            }
            Slots::PlainDate(date, _) => (Plain::Date, date.epoch_days(), noon),
            Slots::PlainYearMonth(date, _) => (Plain::YearMonth, date.epoch_days(), noon),
            Slots::PlainMonthDay(date, _) => (Plain::MonthDay, date.epoch_days(), noon),
            Slots::PlainTime(time) => (Plain::Time, 0, time.nanoseconds()),
            Slots::PlainDateTime(dt, _) => {
                (Plain::DateTime, dt.date.epoch_days(), dt.time.nanoseconds())
            }
        };
        let options = options.plain(kind).ok_or(ErrorKind::Type)?;
        let millis = i64::from(day)
            .checked_mul(86_400_000)
            .ok_or(ErrorKind::Range)?
            .checked_add(nanos.div_euclid(1_000_000))
            .ok_or(ErrorKind::Range)?;
        Ok(Self {
            moment: Moment::plain(millis).ok_or(ErrorKind::Range)?,
            options,
        })
    }

    fn instant(instant: Instant, options: Options) -> Result<Self, ErrorKind> {
        let time = Time::from_millis(instant.milliseconds()).ok_or(ErrorKind::Range)?;
        Ok(Self {
            moment: time.into(),
            options,
        })
    }
}

// Temporal preserves links. The rendering service accepts primary zone tokens.
fn formatter_zone(zone: Zone) -> Option<TimeZone> {
    if let Some(minutes) = zone.minutes() {
        return TimeZone::from_minutes(minutes);
    }
    let name = time_zone::Zone::from_token(Zone::VERSION, zone.token()?)?;
    TimeZone::from_token(Zone::VERSION, name.primary().token())
}
