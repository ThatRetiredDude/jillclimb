//! ECMA-402 currency codes and sanctioned measurement units.
#![no_std]

use core::iter::Copied;
use core::slice::Iter;
use core::str;

macro_rules! units {
    ($($id:ident, $name:literal;)+) => {
        /// Capacity for two of the longest sanctioned names and their separator.
        pub const UNIT_WIDTH: usize = {
            let mut longest = 0;
            $(if $name.len() > longest { longest = $name.len(); })+
            longest * 2 + PER.len()
        };

        const UNITS: &[&str] = &[$($name,)+];

        /// A sanctioned single unit identifier from ECMA-402 Table 2.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum SingleUnit { $($id,)+ }

        impl SingleUnit {
            pub fn parse(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$id),)+
                    _ => None,
                }
            }

            pub const fn name(self) -> &'static str {
                match self { $(Self::$id => $name,)+ }
            }
        }
    };
}

const PER: &str = "-per-";

// Intl.supportedValuesOf requires code unit order.
units! {
    Acre, "acre";
    Bit, "bit";
    Byte, "byte";
    Celsius, "celsius";
    Centimeter, "centimeter";
    Day, "day";
    Degree, "degree";
    Fahrenheit, "fahrenheit";
    FluidOunce, "fluid-ounce";
    Foot, "foot";
    Gallon, "gallon";
    Gigabit, "gigabit";
    Gigabyte, "gigabyte";
    Gram, "gram";
    Hectare, "hectare";
    Hour, "hour";
    Inch, "inch";
    Kilobit, "kilobit";
    Kilobyte, "kilobyte";
    Kilogram, "kilogram";
    Kilometer, "kilometer";
    Liter, "liter";
    Megabit, "megabit";
    Megabyte, "megabyte";
    Meter, "meter";
    Microsecond, "microsecond";
    Mile, "mile";
    MileScandinavian, "mile-scandinavian";
    Milliliter, "milliliter";
    Millimeter, "millimeter";
    Millisecond, "millisecond";
    Minute, "minute";
    Month, "month";
    Nanosecond, "nanosecond";
    Ounce, "ounce";
    Percent, "percent";
    Petabyte, "petabyte";
    Pound, "pound";
    Second, "second";
    Stone, "stone";
    Terabit, "terabit";
    Terabyte, "terabyte";
    Week, "week";
    Yard, "yard";
    Year, "year";
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Unit {
    numerator: SingleUnit,
    denominator: Option<SingleUnit>,
}

impl Unit {
    pub const fn single(numerator: SingleUnit) -> Self {
        Self {
            numerator,
            denominator: None,
        }
    }

    pub fn parse(input: &[u16]) -> Option<Self> {
        let mut buffer = [0; UNIT_WIDTH];
        let bytes = buffer.get_mut(..input.len())?;
        for (byte, &unit) in bytes.iter_mut().zip(input) {
            *byte = u8::try_from(unit).ok()?;
        }
        let spelling = str::from_utf8(bytes).ok()?;
        let split = bytes
            .windows(PER.len())
            .position(|part| part == PER.as_bytes());
        let (first, denominator) = match split {
            None => (spelling, None),
            Some(at) => {
                let (first, suffix) = spelling.split_at_checked(at)?;
                (first, Some(SingleUnit::parse(suffix.strip_prefix(PER)?)?))
            }
        };
        Some(Self {
            numerator: SingleUnit::parse(first)?,
            denominator,
        })
    }

    pub fn names(self) -> (&'static str, Option<&'static str>) {
        (
            self.numerator.name(),
            self.denominator.map(SingleUnit::name),
        )
    }

    pub fn identifier(self, output: &mut [u8; UNIT_WIDTH]) -> Option<&str> {
        let (first, last) = self.names();
        let Some(last) = last else {
            return Some(first);
        };
        let mut end = 0_usize;
        for part in [first, PER, last] {
            let start = end;
            end = end.checked_add(part.len())?;
            output.get_mut(start..end)?.copy_from_slice(part.as_bytes());
        }
        str::from_utf8(output.get(..end)?).ok()
    }
}

/// Well-formed codes need not designate an assigned or active currency.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Currency([u8; 3]);

impl Currency {
    pub fn parse(input: &[u16]) -> Option<Self> {
        let mut code = [0; 3];
        if input.len() != code.len() {
            return None;
        }
        for (letter, &unit) in code.iter_mut().zip(input) {
            let byte = u8::try_from(unit).ok()?;
            if !byte.is_ascii_alphabetic() {
                return None;
            }
            *letter = byte.to_ascii_uppercase();
        }
        Some(Self(code))
    }

    pub fn code(&self) -> Option<&str> {
        str::from_utf8(&self.0).ok()
    }
}

pub fn available_units() -> Copied<Iter<'static, &'static str>> {
    UNITS.iter().copied()
}
