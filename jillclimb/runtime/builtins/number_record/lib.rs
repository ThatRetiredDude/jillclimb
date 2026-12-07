//! Logical snapshot fields of number formatters and plural rules.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_intl_available::NAME_WIDTH;
use jillclimb_number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Locale, Notation,
    Options, PluralKind, PluralLocale, PluralOptions, Precision, Range, RoundingMode, Sign, Style,
    TrailingZero, UnitDisplay,
};
use jillclimb_number_unit::{Currency, UNIT_WIDTH, Unit};
use jillclimb_numbering_system::System;
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

// Stable tags have no dependency on Rust enum layouts. Identifiers are
// encoded by name so adding a currency, unit or digit block cannot change
// the interpretation of an existing snapshot.
macro_rules! tags {
    ($ty:ident, $($tag:literal => $variant:ident $(($payload:path))?),+ $(,)?) => {
        impl Tagged for $ty {
            fn tag(self) -> u8 {
                match self { $(Self::$variant $(($payload))? => $tag,)+ }
            }

            fn decode(tag: u8) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$variant $(($payload))?),)+
                    _ => None,
                }
            }
        }
    };
}

const VERSION: u8 = 1;
const NAMED_LOCALE: u8 = 2;

trait Tagged: Sized {
    fn tag(self) -> u8;
    fn decode(tag: u8) -> Option<Self>;
}

tags!(CurrencyDisplay, 0 => Symbol, 1 => NarrowSymbol, 2 => Code, 3 => Name);
tags!(CurrencySign, 0 => Standard, 1 => Accounting);
tags!(UnitDisplay, 0 => Short, 1 => Narrow, 2 => Long);
tags!(
    Notation,
    0 => Standard,
    1 => Scientific,
    2 => Engineering,
    3 => Compact(CompactDisplay::Short),
    4 => Compact(CompactDisplay::Long),
);
tags!(Grouping, 0 => Auto, 1 => Always, 2 => Min2, 3 => Off);
tags!(Sign, 0 => Auto, 1 => Never, 2 => Always, 3 => ExceptZero, 4 => Negative);
tags!(
    RoundingMode,
    0 => Ceil,
    1 => Floor,
    2 => Expand,
    3 => Trunc,
    4 => HalfCeil,
    5 => HalfFloor,
    6 => HalfExpand,
    7 => HalfTrunc,
    8 => HalfEven,
);
tags!(TrailingZero, 0 => Auto, 1 => StripIfInteger);
tags!(PluralKind, 0 => Cardinal, 1 => Ordinal);

/// A locale can retain the numbering system extension only when the
/// formatter uses that same system.
pub fn valid_locale(units: &[u16], options: Options) -> bool {
    options.locale_units(false).eq(units.iter().copied())
        || options.locale_units(true).eq(units.iter().copied())
}

/// Preserve the original English version and the named locale encoding
/// for services that use the same locale data as number formatters.
pub fn write_number_locale<H, W>(
    out: &mut Encoder<'_, H, W>,
    locale: Locale,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    write_locale(out, locale.name())
}

/// Accept an available canonical name or the original English version.
pub fn read_number_locale<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Locale, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    read_locale(input, Locale::English, Locale::lookup)
}

/// Formatters preserve the same canonical digit names.
pub fn write_system<H, W>(
    out: &mut Encoder<'_, H, W>,
    system: System,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    write_name(out, system.name())
}

pub fn read_system<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<System, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let mut buffer = [0; 8];
    let name = read_name(input, &mut buffer)?;
    let system = System::parse(name).ok_or(SnapshotError::Invalid)?;
    if !system.name().encode_utf16().eq(name.iter().copied()) {
        return Err(SnapshotError::Invalid);
    }
    Ok(system)
}

/// Encode options without exposing private IDs or representation bytes.
pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: Options,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    write_number_locale(out, options.locale)?;
    write_system(out, options.system)?;
    match options.style {
        Style::Decimal => out.u8(0)?,
        Style::Percent => out.u8(1)?,
        Style::Currency {
            code,
            display,
            sign,
        } => {
            out.u8(2)?;
            write_name(out, code.code().ok_or(SnapshotError::Invalid)?)?;
            out.u8(display.tag())?;
            out.u8(sign.tag())?;
        }
        Style::Unit { unit, display } => {
            out.u8(3)?;
            let mut name = [0; UNIT_WIDTH];
            write_name(
                out,
                unit.identifier(&mut name).ok_or(SnapshotError::Invalid)?,
            )?;
            out.u8(display.tag())?;
        }
    }
    out.u8(options.notation.tag())?;
    out.u8(options.grouping.tag())?;
    out.u8(options.sign.tag())?;
    out.u8(options.mode.tag())?;
    out.u8(options.trailing.tag())?;
    write_digits(out, options.digits)
}

/// A plural rules instance retains only its resolved locale, without
/// extensions. Version 1 implicitly selects English.
pub fn write_plural<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: PluralOptions,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    write_locale(out, options.locale.name())?;
    out.u8(options.kind.tag())?;
    out.u8(options.notation.tag())?;
    out.u8(options.mode.tag())?;
    out.u8(options.trailing.tag())?;
    write_digits(out, options.digits)
}

fn write_digits<H, W>(
    out: &mut Encoder<'_, H, W>,
    digits: DigitOptions,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.u8(digits.integer())?;
    out.u16(digits.increment())?;
    let (tag, first, second) = match digits.precision() {
        Precision::Fraction(r) => (0, r, None),
        Precision::Significant(r) => (1, r, None),
        Precision::More {
            fraction,
            significant,
        } => (2, fraction, Some(significant)),
        Precision::Less {
            fraction,
            significant,
        } => (3, fraction, Some(significant)),
    };
    out.u8(tag)?;
    out.u8(first.min)?;
    out.u8(first.max)?;
    if let Some(range) = second {
        out.u8(range.min)?;
        out.u8(range.max)?;
    }
    Ok(())
}

/// Import only accepted canonical spellings and valid option combinations.
/// The heap also verifies the resolved locale and any bound function link.
pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Options, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let locale = read_number_locale(input)?;
    let system = read_system(input)?;
    let style = match input.u8()? {
        0 => Style::Decimal,
        1 => Style::Percent,
        2 => {
            let mut buffer = [0; 3];
            let name = read_name(input, &mut buffer)?;
            let code = Currency::parse(name).ok_or(SnapshotError::Invalid)?;
            if !code
                .code()
                .ok_or(SnapshotError::Invalid)?
                .encode_utf16()
                .eq(name.iter().copied())
            {
                return Err(SnapshotError::Invalid);
            }
            Style::Currency {
                code,
                display: read_tag(input)?,
                sign: read_tag(input)?,
            }
        }
        3 => {
            let mut buffer = [0; UNIT_WIDTH];
            let name = read_name(input, &mut buffer)?;
            let unit = Unit::parse(name).ok_or(SnapshotError::Invalid)?;
            Style::Unit {
                unit,
                display: read_tag(input)?,
            }
        }
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(Options {
        locale,
        system,
        style,
        notation: read_tag(input)?,
        grouping: read_tag(input)?,
        sign: read_tag(input)?,
        mode: read_tag(input)?,
        trailing: read_tag(input)?,
        digits: read_digits(input)?,
    })
}

/// Every tag and precision combination is verified before constructing
/// the slot. This record contains no handles or capability bindings.
pub fn read_plural<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<PluralOptions, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(PluralOptions {
        locale: read_locale(input, PluralLocale::ENGLISH, PluralLocale::lookup)?,
        kind: read_tag(input)?,
        notation: read_tag(input)?,
        mode: read_tag(input)?,
        trailing: read_tag(input)?,
        digits: read_digits(input)?,
    })
}

fn write_locale<H, W>(
    out: &mut Encoder<'_, H, W>,
    name: &str,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    if name == "en" {
        out.u8(VERSION)
    } else {
        out.u8(NAMED_LOCALE)?;
        write_name(out, name)
    }
}

fn read_locale<H, R, T>(
    input: &mut Decoder<'_, H, R>,
    english: T,
    exact: impl FnOnce(&[u16]) -> Option<T>,
) -> Result<T, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
    T: Eq,
{
    match input.u8()? {
        VERSION => Ok(english),
        NAMED_LOCALE => {
            let mut buffer = [0; NAME_WIDTH];
            let name = read_name(input, &mut buffer)?;
            let locale = exact(name).ok_or(SnapshotError::Invalid)?;
            if locale == english {
                return Err(SnapshotError::Invalid);
            }
            Ok(locale)
        }
        _ => Err(SnapshotError::Version),
    }
}

fn read_digits<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<DigitOptions, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let integer = input.u8()?;
    let increment = input.u16()?;
    let precision = match input.u8()? {
        0 => Precision::Fraction(read_range(input)?),
        1 => Precision::Significant(read_range(input)?),
        2 => Precision::More {
            fraction: read_range(input)?,
            significant: read_range(input)?,
        },
        3 => Precision::Less {
            fraction: read_range(input)?,
            significant: read_range(input)?,
        },
        _ => return Err(SnapshotError::Invalid),
    };
    DigitOptions::new(integer, precision, increment).map_err(|_| SnapshotError::Invalid)
}

fn write_name<H, W>(
    out: &mut Encoder<'_, H, W>,
    name: &str,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.u8(u8::try_from(name.len()).map_err(|_| SnapshotError::Invalid)?)?;
    for byte in name.bytes() {
        out.u8(byte)?;
    }
    Ok(())
}

fn read_name<'a, H, R>(
    input: &mut Decoder<'_, H, R>,
    dest: &'a mut [u16],
) -> Result<&'a [u16], SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let len = usize::from(input.u8()?);
    let name = dest.get_mut(..len).ok_or(SnapshotError::Invalid)?;
    for unit in name.iter_mut() {
        let byte = input.u8()?;
        if !byte.is_ascii() {
            return Err(SnapshotError::Invalid);
        }
        *unit = u16::from(byte);
    }
    Ok(name)
}

fn read_tag<T, H, R>(input: &mut Decoder<'_, H, R>) -> Result<T, SnapshotError<H::Error, R::Error>>
where
    T: Tagged,
    H: Host,
    R: Reader,
{
    T::decode(input.u8()?).ok_or(SnapshotError::Invalid)
}

fn read_range<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Range, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(Range {
        min: input.u8()?,
        max: input.u8()?,
    })
}
