//! Logical `Intl.DurationFormat` fields. Restore goes through the same builder
//! as construction and rejects values that would require normalization.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_duration_style::{Builder, Locale, Options, Style, UnitOptions, UnitStyle};
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

// Wire tokens use these fixed orders independent of enum representation.
const VERSION: u8 = 1;
const NAMED: u8 = 0x80 | VERSION;
const STYLES: [Style; 4] = [Style::Short, Style::Long, Style::Narrow, Style::Digital];
const UNITS: [UnitStyle; 5] = [
    UnitStyle::Short,
    UnitStyle::Long,
    UnitStyle::Narrow,
    UnitStyle::Numeric,
    UnitStyle::TwoDigit,
];

pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: Options,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    if options.locale() == Locale::English {
        out.u8(VERSION)?;
    } else {
        out.u8(NAMED)?;
        jillclimb_number_record::write_number_locale(out, options.locale())?;
    }
    jillclimb_number_record::write_system(out, options.system())?;
    out.flag(options.extension().is_some())?;
    out.u8(token(&STYLES, options.style()).ok_or(SnapshotError::Invalid)?)?;
    for field in options.units() {
        out.u8(token(&UNITS, field.style).ok_or(SnapshotError::Invalid)?)?;
        out.flag(field.always)?;
    }
    out.u8(options.digits().unwrap_or(u8::MAX))
}

pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Options, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let locale = match input.u8()? {
        VERSION => Locale::English,
        NAMED => {
            let name = jillclimb_number_record::read_number_locale(input)?;
            if name == Locale::English {
                return Err(SnapshotError::Invalid);
            }
            name
        }
        _ => return Err(SnapshotError::Version),
    };
    let system = jillclimb_number_record::read_system(input)?;
    let extension = input.flag()?;
    let style = *STYLES
        .get(usize::from(input.u8()?))
        .ok_or(SnapshotError::Invalid)?;
    let mut builder = Builder::new(locale, system, extension, style);
    while builder.unit().is_some() {
        let style = *UNITS
            .get(usize::from(input.u8()?))
            .ok_or(SnapshotError::Invalid)?;
        let always = input.flag()?;
        if builder.push(Some(style), Some(always)) != Some(UnitOptions { style, always }) {
            return Err(SnapshotError::Invalid);
        }
    }
    let digits = input.u8()?;
    builder
        .finish((digits != u8::MAX).then_some(digits))
        .ok_or(SnapshotError::Invalid)
}

fn token<T>(list: &[T], value: T) -> Option<u8>
where
    T: Copy + PartialEq,
{
    let i = list.iter().position(|v| *v == value)?;
    u8::try_from(i).ok()
}
