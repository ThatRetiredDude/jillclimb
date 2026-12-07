//! Stable snapshot fields for a relative time formatter.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_policy::Host;
use jillclimb_relative_style::{Locale, Numeric, Options, Style};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

// The original three style bytes continue to identify English formatters.
const NAMED: u8 = 0x80;

pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: Options,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let style = options.style.tag();
    if options.locale == Locale::English {
        out.u8(style)?;
    } else {
        out.u8(style | NAMED)?;
        jillclimb_number_record::write_number_locale(out, options.locale)?;
    }
    out.flag(options.numeric == Numeric::Auto)?;
    out.flag(options.extension)?;
    jillclimb_number_record::write_system(out, options.system)
}

pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Options, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let token = input.u8()?;
    let style = Style::from_tag(token & !NAMED).ok_or(SnapshotError::Invalid)?;
    let locale = if token & NAMED == 0 {
        Locale::English
    } else {
        let locale = jillclimb_number_record::read_number_locale(input)?;
        if locale == Locale::English {
            return Err(SnapshotError::Invalid);
        }
        locale
    };
    let numeric = if input.flag()? {
        Numeric::Auto
    } else {
        Numeric::Always
    };
    Ok(Options {
        style,
        locale,
        numeric,
        extension: input.flag()?,
        system: jillclimb_number_record::read_system(input)?,
    })
}
