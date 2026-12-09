//! Typed snapshot records for immutable Temporal values.
#![no_std]

use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, FieldError, Fields, Reader, SnapshotError, Writer};
use jillclimb_temporal::{Calendar, Date, DateTime, Instant, Slots, Temporal, Time, Zone};

pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    value: Temporal,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let slots = value.slots();
    let (tag, date, time) = match slots {
        Slots::Instant(i) => (0, Some(i.utc().date), Some(i.utc().time)),
        Slots::PlainDate(d, _) => (1, Some(d), None),
        Slots::PlainTime(t) => (2, None, Some(t)),
        Slots::PlainDateTime(dt, _) => (3, Some(dt.date), Some(dt.time)),
        Slots::ZonedDateTime(i, _, _) => (4, Some(i.utc().date), Some(i.utc().time)),
        Slots::PlainYearMonth(d, _) => (5, Some(d), None),
        Slots::PlainMonthDay(d, _) => (6, Some(d), None),
    };
    out.u8(tag)?;
    if let Some(date) = date {
        out.u32(date.epoch_days().cast_unsigned())?;
    }
    if let Some(time) = time {
        out.u64(time.nanoseconds().cast_unsigned())?;
    }
    if let Some(calendar) = slots.calendar() {
        out.u8(calendar.token())?;
    }
    if let Slots::ZonedDateTime(_, zone, _) = slots {
        if let Some(minutes) = zone.minutes() {
            out.u8(1)?;
            out.u16(minutes.cast_unsigned())?;
        } else if zone == Zone::UTC {
            out.u8(0)?;
        } else {
            out.u8(2)?;
            out.u32(Zone::VERSION)?;
            out.u16(zone.token().ok_or(SnapshotError::Invalid)?)?;
        }
    }
    Ok(())
}

pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Temporal, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    input.fields(read_fields)
}

fn read_fields<H, R>(input: &mut Fields<'_, H, R>) -> Result<Temporal, FieldError>
where
    H: Host,
    R: Reader,
{
    let tag = input.u8()?;
    let slots = match tag {
        0 | 4 => {
            let utc = date_time(input)?;
            let instant = Instant::new(utc.nanoseconds()).ok_or(SnapshotError::Invalid)?;
            if tag == 0 {
                Slots::Instant(instant)
            } else {
                let calendar = calendar(input)?;
                Slots::ZonedDateTime(instant, zone(input)?, calendar)
            }
        }
        1 | 5 | 6 => {
            let date = Date::from_epoch_days(input.u32()?.cast_signed());
            let calendar = calendar(input)?;
            if tag == 1 {
                Slots::PlainDate(date, calendar)
            } else if tag == 5 {
                Slots::PlainYearMonth(date, calendar)
            } else {
                Slots::PlainMonthDay(date, calendar)
            }
        }
        2 => Slots::PlainTime(time(input)?),
        3 => Slots::PlainDateTime(date_time(input)?, calendar(input)?),
        _ => return Err(SnapshotError::Invalid),
    };
    Temporal::new(slots).ok_or(SnapshotError::Invalid)
}

fn date_time<H, R>(input: &mut Fields<'_, H, R>) -> Result<DateTime, FieldError>
where
    H: Host,
    R: Reader,
{
    Ok(DateTime {
        date: Date::from_epoch_days(input.u32()?.cast_signed()),
        time: time(input)?,
    })
}

fn time<H, R>(input: &mut Fields<'_, H, R>) -> Result<Time, FieldError>
where
    H: Host,
    R: Reader,
{
    Time::from_nanoseconds(input.u64()?.cast_signed()).ok_or(SnapshotError::Invalid)
}

fn calendar<H, R>(input: &mut Fields<'_, H, R>) -> Result<Calendar, FieldError>
where
    H: Host,
    R: Reader,
{
    let token = input.u8()?;
    Calendar::from_token(token).ok_or(SnapshotError::Invalid)
}

fn zone<H, R>(input: &mut Fields<'_, H, R>) -> Result<Zone, FieldError>
where
    H: Host,
    R: Reader,
{
    match input.u8()? {
        0 => Ok(Zone::UTC),
        1 => Zone::offset(input.u16()?.cast_signed()).ok_or(SnapshotError::Invalid),
        2 => {
            let version = input.u32()?;
            if version != Zone::VERSION {
                return Err(SnapshotError::Version);
            }
            Zone::from_token(version, input.u16()?)
                .filter(|&z| z != Zone::UTC)
                .ok_or(SnapshotError::Invalid)
        }
        _ => Err(SnapshotError::Invalid),
    }
}
