//! Snapshot codec for immutable renderer options. Spelling is independent
//! of Rust's enum representation, including the ordering of variants.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Language, Mode, Month, Name, NumberingSystem,
    Options, Settings, Style, TimeZone, ZoneName,
};
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

const LONGEST: usize = jillclimb_date_style::CALENDAR_UNITS;
// Bind localized widths and labels to the same base as the locale slot.
const VERSION: u8 = 5;

/// The only valid locale extensions are retained, resolved keywords,
/// in canonical order. Unsupported, duplicate and conflicting keys fail.
pub fn valid_locale(units: &[u16], options: Options) -> bool {
    let settings = options.settings();
    let name = settings.language.name();
    let Some((base, tail)) = units.split_at_checked(name.len()) else {
        return false;
    };
    if !base.iter().copied().eq(name.encode_utf16()) {
        return false;
    }
    if tail.is_empty() {
        return true;
    }
    let Some(mut remaining) = tail.strip_prefix(&b"-u".map(u16::from)) else {
        return false;
    };
    if remaining.is_empty() {
        return false;
    }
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
    let s = options
        .constructor_request()
        .ok_or(SnapshotError::Invalid)?;
    let f = s.fields;
    out.u8(VERSION)?;
    // A regional identifier also binds to the pinned transition data.
    match s.time_zone {
        TimeZone::Offset(offset) => {
            out.u8(0)?;
            out.u16(offset.offset_minutes().cast_unsigned())?;
        }
        TimeZone::UTC => out.u8(1)?,
        TimeZone::Named(id) => {
            out.u8(2)?;
            out.u32(TimeZone::VERSION)?;
            out.u16(id.token())?;
        }
    }
    out.u8(f.fraction.map_or(0, Fraction::digits))?;
    for name in [
        Some(s.calendar.name()),
        Some(s.hour_cycle.name()),
        Some(s.numbering_system.name()),
        Some(s.language.name()),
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
    if input.u8()? != VERSION {
        return Err(SnapshotError::Version);
    }
    let time_zone = match input.u8()? {
        0 => TimeZone::from_minutes(input.u16()?.cast_signed()).ok_or(SnapshotError::Invalid)?,
        1 => TimeZone::UTC,
        2 => {
            let version = input.u32()?;
            if version != TimeZone::VERSION {
                return Err(SnapshotError::Version);
            }
            let zone = TimeZone::from_token(version, input.u16()?).ok_or(SnapshotError::Invalid)?;
            if zone == TimeZone::UTC {
                return Err(SnapshotError::Invalid);
            }
            zone
        }
        _ => return Err(SnapshotError::Invalid),
    };
    let digits = input.u8()?;
    let fraction = if digits == 0 {
        None
    } else {
        Some(Fraction::from_number(f64::from(digits)).ok_or(SnapshotError::Invalid)?)
    };
    let calendar = word(input, |text| {
        let value = Calendar::parse(text)?;
        text.iter()
            .copied()
            .eq(value.name().encode_utf16())
            .then_some(value)
    })?
    .ok_or(SnapshotError::Invalid)?;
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
        language: word(input, Language::parse)?.ok_or(SnapshotError::Invalid)?,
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
    Options::resolve(settings, Mode::Constructor).map_err(|_| SnapshotError::Invalid)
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
