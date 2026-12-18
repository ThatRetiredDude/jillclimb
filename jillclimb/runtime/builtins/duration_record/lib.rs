//! Logical `Intl.DurationFormat` fields. Restore goes through the same builder
//! as construction and rejects values that would require normalization.

#![no_std]

use jillclimb_duration_style::{Builder, Locale, Options, Style, UnitOptions};
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, Snapshot, SnapshotError, Writer};

const VERSION: u8 = 1;
const NAMED: u8 = 0x80 | VERSION;

pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: Options,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    if options.locale() == Locale::English {
        out.named_u8("duration_version", VERSION)?;
    } else {
        out.named_u8("duration_version", NAMED)?;
        jillclimb_number_record::write_number_locale(out, options.locale())?;
    }
    jillclimb_number_record::write_system(out, options.system())?;
    out.named_flag("duration_extension", options.extension().is_some())?;
    options.style().write_snapshot(out, "duration_style")?;
    for field in options.units() {
        field.write_snapshot(out, "duration_unit")?;
    }
    out.named_u8(
        "duration_fractional_digits",
        options.digits().unwrap_or(u8::MAX),
    )
}

pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Options, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let locale = match input.named_u8("duration_version")? {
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
    let extension = input.named_flag("duration_extension")?;
    let style = Style::read_snapshot(input, "duration_style")?;
    let mut builder = Builder::new(locale, system, extension, style);
    while builder.unit().is_some() {
        let unit = UnitOptions::read_snapshot(input, "duration_unit")?;
        if builder.push(Some(unit.style), Some(unit.always)) != Some(unit) {
            return Err(SnapshotError::Invalid);
        }
    }
    let digits = input.named_u8("duration_fractional_digits")?;
    builder
        .finish((digits != u8::MAX).then_some(digits))
        .ok_or(SnapshotError::Invalid)
}
