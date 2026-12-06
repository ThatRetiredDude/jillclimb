//! Snapshot codec for immutable renderer options. Spelling is independent
//! of Rust's enum representation, including the ordering of variants.

#![no_std]
#![forbid(unsafe_code)]

use date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Mode, Month, Name, NumberingSystem, Options,
    Settings, Style, TimeZone, ZoneName,
};
use policy::Host;
use snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

const LONGEST: usize = "shortGeneric".len();

/// The only valid locale extensions are retained, resolved keywords,
/// in canonical order. Unsupported, duplicate and conflicting keys fail.
pub fn valid_locale(units: &[u16], options: Options) -> bool {
    if units == b"en".map(u16::from) {
        return true;
    }
    let Some(mut remaining) = units.strip_prefix(&b"en-u".map(u16::from)) else {
        return false;
    };
    if remaining.is_empty() {
        return false;
    }
    let settings = options.settings();
    for (key, value) in [
        (*b"-ca-", settings.calendar.name()),
        (*b"-hc-", settings.hour_cycle.name()),
        (*b"-nu-", settings.numbering_system.name()),
    ] {
        if let Some(tail) = remaining.strip_prefix(&key.map(u16::from)) {
            let Some((word, rest)) = tail.split_at_checked(value.len()) else {
                return false;
            };
            if !word.iter().copied().eq(value.encode_utf16()) {
                return false;
            }
            remaining = rest;
        }
    }
    remaining.is_empty()
}

pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: Options,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let s = options.settings();
    let f = s.fields;
    let utc = s.time_zone == TimeZone::UTC;
    out.flag(utc)?;
    if !utc {
        out.u16(s.time_zone.offset_minutes().cast_unsigned())?;
    }
    out.u8(f.fraction.map_or(0, Fraction::digits))?;
    for name in [
        Some(s.calendar.name()),
        Some(s.hour_cycle.name()),
        Some(s.numbering_system.name()),
        s.date_style.map(Style::name),
        s.time_style.map(Style::name),
        f.weekday.map(Name::name),
        f.era.map(Name::name),
        f.year.map(Digits::name),
        f.month.map(Month::name),
        f.day.map(Digits::name),
        f.day_period.map(Name::name),
        f.hour.map(Digits::name),
        f.minute.map(Digits::name),
        f.second.map(Digits::name),
        f.zone_name.map(ZoneName::name),
    ] {
        let name = name.unwrap_or("");
        if name.len() > LONGEST {
            return Err(SnapshotError::Invalid);
        }
        out.u8(u8::try_from(name.len()).map_err(|_| SnapshotError::Invalid)?)?;
        for byte in name.bytes() {
            out.u8(byte)?;
        }
    }
    Ok(())
}

pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Options, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let time_zone = if input.flag()? {
        TimeZone::UTC
    } else {
        TimeZone::from_minutes(input.u16()?.cast_signed()).ok_or(SnapshotError::Invalid)?
    };
    let digits = input.u8()?;
    let fraction = if digits == 0 {
        None
    } else {
        Some(Fraction::from_number(f64::from(digits)).ok_or(SnapshotError::Invalid)?)
    };
    let calendar = word(input, Calendar::parse)?.ok_or(SnapshotError::Invalid)?;
    let hour_cycle = word(input, HourCycle::parse)?.ok_or(SnapshotError::Invalid)?;
    let numbering_system = word(input, |text| {
        let system = NumberingSystem::parse(text)?;
        text.iter()
            .copied()
            .eq(system.name().encode_utf16())
            .then_some(system)
    })?
    .ok_or(SnapshotError::Invalid)?;
    let settings = Settings {
        calendar,
        numbering_system,
        hour_cycle,
        time_zone,
        date_style: word(input, Style::parse)?,
        time_style: word(input, Style::parse)?,
        fields: Fields {
            weekday: word(input, Name::parse)?,
            era: word(input, Name::parse)?,
            year: word(input, Digits::parse)?,
            month: word(input, Month::parse)?,
            day: word(input, Digits::parse)?,
            day_period: word(input, Name::parse)?,
            hour: word(input, Digits::parse)?,
            minute: word(input, Digits::parse)?,
            second: word(input, Digits::parse)?,
            zone_name: word(input, ZoneName::parse)?,
            fraction,
        },
    };
    let options =
        Options::resolve(settings, Mode::Constructor).map_err(|_| SnapshotError::Invalid)?;
    // Reject omitted defaults and inconsistent pattern widths instead of
    // quietly changing the object represented by an untrusted snapshot.
    if options.settings() != settings {
        return Err(SnapshotError::Invalid);
    }
    Ok(options)
}

fn word<H, R, T>(
    input: &mut Decoder<'_, H, R>,
    parse: impl FnOnce(&[u16]) -> Option<T>,
) -> Result<Option<T>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let len = usize::from(input.u8()?);
    if len == 0 {
        return Ok(None);
    }
    let mut scratch = [0; LONGEST];
    let word = scratch.get_mut(..len).ok_or(SnapshotError::Invalid)?;
    for unit in word.iter_mut() {
        *unit = u16::from(input.u8()?);
    }
    Ok(Some(parse(word).ok_or(SnapshotError::Invalid)?))
}
