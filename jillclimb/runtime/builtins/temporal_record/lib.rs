//! Typed snapshot records for immutable Temporal values.
#![no_std]

use jillclimb_policy::Host;
use jillclimb_snapshot::{
    Decoder, Encoder, MigrationIssue, Reader, RecordStep, Section, SnapshotError, Writer,
};
use jillclimb_temporal::{Calendar, Date, DateTime, Instant, Slots, Temporal, Time, Zone};

// Every edge widens the domain of the same slot layout. Table
// identities and ISO reference days are preserved without recomputation.
const OFFSET_ZONES: RecordStep = RecordStep::new(Section::Temporal, 736);
const NAMED_ZONES: RecordStep = RecordStep::new(Section::Temporal, 737);
const REGIONAL_CALENDARS: RecordStep = RecordStep::new(Section::Temporal, 740);
const EXTENDED_CALENDARS: RecordStep = RecordStep::new(Section::Temporal, 757);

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
    let schema = original(input)?;
    let tag = input.u8()?;
    let slots = match tag {
        0 | 4 => {
            let utc = date_time(input, schema)?;
            let instant =
                Instant::new(utc.nanoseconds()).ok_or_else(|| SnapshotError::malformed(schema))?;
            if tag == 0 {
                Slots::Instant(instant)
            } else {
                let calendar = calendar(input, schema)?;
                Slots::ZonedDateTime(instant, zone(input, schema)?, calendar)
            }
        }
        1 | 5 | 6 => {
            let date = Date::from_epoch_days(input.u32()?.cast_signed());
            let calendar = calendar(input, schema)?;
            if tag == 1 {
                Slots::PlainDate(date, calendar)
            } else if tag == 5 {
                Slots::PlainYearMonth(date, calendar)
            } else {
                Slots::PlainMonthDay(date, calendar)
            }
        }
        2 => Slots::PlainTime(time(input, schema)?),
        3 => Slots::PlainDateTime(date_time(input, schema)?, calendar(input, schema)?),
        _ => return Err(SnapshotError::malformed(schema)),
    };
    Temporal::new(slots).ok_or_else(|| SnapshotError::malformed(schema))
}

// Prepay each remaining identity-preserving upgrade. Retain the source
// schema to check both the original and current domains before publication.
fn original<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Option<RecordStep>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let Some(writer) = OFFSET_ZONES.admit(input.origin())? else {
        return Ok(None);
    };
    let mut source = OFFSET_ZONES;
    for next in [NAMED_ZONES, REGIONAL_CALENDARS, EXTENDED_CALENDARS] {
        if writer < next.first() {
            input.work(1)?;
        } else {
            source = next;
        }
    }
    Ok(Some(source))
}

fn date_time<H, R>(
    input: &mut Decoder<'_, H, R>,
    schema: Option<RecordStep>,
) -> Result<DateTime, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(DateTime {
        date: Date::from_epoch_days(input.u32()?.cast_signed()),
        time: time(input, schema)?,
    })
}

fn time<H, R>(
    input: &mut Decoder<'_, H, R>,
    schema: Option<RecordStep>,
) -> Result<Time, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Time::from_nanoseconds(input.u64()?.cast_signed())
        .ok_or_else(|| SnapshotError::malformed(schema))
}

fn calendar<H, R>(
    input: &mut Decoder<'_, H, R>,
    schema: Option<RecordStep>,
) -> Result<Calendar, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let token = input.u8()?;
    if let Some(step) = schema {
        let first = match token {
            0 | 1 => OFFSET_ZONES,
            2..=4 => REGIONAL_CALENDARS,
            5..=15 => EXTENDED_CALENDARS,
            _ => return Err(step.error(MigrationIssue::Malformed).into()),
        };
        if step.first() < first.first() {
            return Err(step.error(MigrationIssue::WriterMismatch).into());
        }
    }
    Calendar::from_token(token).ok_or_else(|| SnapshotError::malformed(schema))
}

fn zone<H, R>(
    input: &mut Decoder<'_, H, R>,
    schema: Option<RecordStep>,
) -> Result<Zone, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    match input.u8()? {
        0 => Ok(Zone::UTC),
        1 => {
            Zone::offset(input.u16()?.cast_signed()).ok_or_else(|| SnapshotError::malformed(schema))
        }
        2 => {
            if let Some(step) = schema
                && step.first() < NAMED_ZONES.first()
            {
                return Err(step.error(MigrationIssue::WriterMismatch).into());
            }
            let version = input.u32()?;
            // All historical named-zone writers used table revision 1.
            if version != Zone::VERSION || (schema.is_some() && version != 1) {
                return Err(match schema {
                    Some(step) => step.error(MigrationIssue::DataVersion).into(),
                    None => SnapshotError::Version,
                });
            }
            Zone::from_token(version, input.u16()?)
                .filter(|&z| z != Zone::UTC)
                .ok_or_else(|| SnapshotError::malformed(schema))
        }
        _ => Err(SnapshotError::malformed(schema)),
    }
}
