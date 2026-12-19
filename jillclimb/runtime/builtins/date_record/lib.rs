//! Snapshot codec for immutable renderer options. Spelling is independent
//! of Rust's enum representation, including the ordering of variants.

#![no_std]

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
    let Some(settings) = options.constructor_request() else {
        return false;
    };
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
    out.named_u8("date_version", VERSION)?;
    // A regional identifier also binds to the pinned transition data.
    match s.time_zone {
        TimeZone::Offset(offset) => {
            out.named_u8("zone_kind", 0)?;
            out.named_u16("offset_minutes", offset.offset_minutes().cast_unsigned())?;
        }
        TimeZone::UTC => out.named_u8("zone_kind", 1)?,
        TimeZone::Named(id) => {
            out.named_u8("zone_kind", 2)?;
            out.named_u32("zone_version", TimeZone::VERSION)?;
            out.named_u16("zone_token", id.token())?;
        }
    }
    out.named_u8("fractional_digits", f.fraction.map_or(0, Fraction::digits))?;
    for (field, name) in [
        ("calendar", Some(s.calendar.name())),
        ("hour_cycle", Some(s.hour_cycle.name())),
        ("numbering_system", Some(s.numbering_system.name())),
        ("language", Some(s.language.name())),
        ("date_style", s.date_style.map(Style::name)),
        ("time_style", s.time_style.map(Style::name)),
        ("weekday", f.weekday.map(Name::name)),
        ("era", f.era.map(Name::name)),
        ("year", f.year.map(Digits::name)),
        ("month", f.month.map(Month::name)),
        ("day", f.day.map(Digits::name)),
        ("day_period", f.day_period.map(Name::name)),
        ("hour", f.hour.map(Digits::name)),
        ("minute", f.minute.map(Digits::name)),
        ("second", f.second.map(Digits::name)),
        ("zone_name", f.zone_name.map(ZoneName::name)),
    ] {
        let name = name.unwrap_or("");
        if name.len() > LONGEST {
            return Err(SnapshotError::Invalid);
        }
        out.begin(field)?;
        out.named_u8(
            "length",
            u8::try_from(name.len()).map_err(|_| SnapshotError::Invalid)?,
        )?;
        for byte in name.bytes() {
            out.named_u8("byte", byte)?;
        }
        out.end()?;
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
    if input.named_u8("date_version")? != VERSION {
        return Err(SnapshotError::Version);
    }
    let time_zone = match input.named_u8("zone_kind")? {
        0 => TimeZone::from_minutes(input.named_u16("offset_minutes")?.cast_signed())
            .ok_or(SnapshotError::Invalid)?,
        1 => TimeZone::UTC,
        2 => {
            let version = input.named_u32("zone_version")?;
            if version != TimeZone::VERSION {
                return Err(SnapshotError::Version);
            }
            let zone = TimeZone::from_token(version, input.named_u16("zone_token")?)
                .ok_or(SnapshotError::Invalid)?;
            if zone == TimeZone::UTC {
                return Err(SnapshotError::Invalid);
            }
            zone
        }
        _ => return Err(SnapshotError::Invalid),
    };
    let digits = input.named_u8("fractional_digits")?;
    let fraction = if digits == 0 {
        None
    } else {
        Some(Fraction::from_number(f64::from(digits)).ok_or(SnapshotError::Invalid)?)
    };
    let calendar = word(input, "calendar", |text| {
        let value = Calendar::parse(text)?;
        text.iter()
            .copied()
            .eq(value.name().encode_utf16())
            .then_some(value)
    })?
    .ok_or(SnapshotError::Invalid)?;
    let hour_cycle = word(input, "hour_cycle", HourCycle::parse)?.ok_or(SnapshotError::Invalid)?;
    let numbering_system = word(input, "numbering_system", |text| {
        let system = NumberingSystem::parse(text)?;
        text.iter()
            .copied()
            .eq(system.name().encode_utf16())
            .then_some(system)
    })?
    .ok_or(SnapshotError::Invalid)?;
    let settings = Settings {
        language: word(input, "language", Language::parse)?.ok_or(SnapshotError::Invalid)?,
        calendar,
        numbering_system,
        hour_cycle,
        time_zone,
        date_style: word(input, "date_style", Style::parse)?,
        time_style: word(input, "time_style", Style::parse)?,
        fields: Fields {
            weekday: word(input, "weekday", Name::parse)?,
            era: word(input, "era", Name::parse)?,
            year: word(input, "year", Digits::parse)?,
            month: word(input, "month", Month::parse)?,
            day: word(input, "day", Digits::parse)?,
            day_period: word(input, "day_period", Name::parse)?,
            hour: word(input, "hour", Digits::parse)?,
            minute: word(input, "minute", Digits::parse)?,
            second: word(input, "second", Digits::parse)?,
            zone_name: word(input, "zone_name", ZoneName::parse)?,
            fraction,
        },
    };
    Options::resolve(settings, Mode::Constructor).map_err(|_| SnapshotError::Invalid)
}

fn word<H, R, T>(
    input: &mut Decoder<'_, H, R>,
    field: &'static str,
    parse: impl FnOnce(&[u16]) -> Option<T>,
) -> Result<Option<T>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    input.begin(field)?;
    let len = usize::from(input.named_u8("length")?);
    if len == 0 {
        input.end()?;
        return Ok(None);
    }
    let mut scratch = [0; LONGEST];
    let word = scratch.get_mut(..len).ok_or(SnapshotError::Invalid)?;
    for unit in word.iter_mut() {
        *unit = u16::from(input.named_u8("byte")?);
    }
    input.end()?;
    Ok(Some(parse(word).ok_or(SnapshotError::Invalid)?))
}
