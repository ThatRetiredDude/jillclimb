//! English Intl number patterns, shared by string and parts output.
#![no_std]
#![forbid(unsafe_code)]

use core::str;

use number_data::{LABEL_WIDTH, Patterns};
use number_round::{Invalid, Magnitude, Rounded, WIDTH};
use number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, Notation, Options, Sign, Style, UnitDisplay,
};
use number_unit::{UNIT_WIDTH, Unit};
use numbering_system::System;
use policy::Fault;

/// No guest storage is borrowed. Both the sizing and emission passes use
/// the same rounded magnitude and already resolved formatting options.
pub struct Localized<'a> {
    options: Options,
    negative: bool,
    amount: Amount<'a>,
}

impl<'a> Localized<'a> {
    /// ECMA-402 converts a Number through its shortest decimal spelling,
    /// preserving negative zero separately.
    pub fn number(
        value: f64,
        options: Options,
        output: &'a mut [u8; WIDTH],
    ) -> Result<Self, Invalid> {
        if value.is_nan() {
            return Ok(Self {
                options,
                negative: false,
                amount: Amount::Nan,
            });
        }
        let negative = value.is_sign_negative();
        if value.is_infinite() {
            return Ok(Self {
                options,
                negative,
                amount: Amount::Infinity,
            });
        }
        let mut digits = [0; 17];
        let (prefix, exponent) = number::significand(value, &mut digits).map_err(|_| Invalid)?;
        let magnitude = Magnitude::new(prefix, exponent, false)?;
        Self::decimal(magnitude, negative, options, output)
    }

    /// Decimal strings keep precision beyond the first 17 digits.
    pub fn decimal(
        value: Magnitude<'_>,
        negative: bool,
        options: Options,
        output: &'a mut [u8; WIDTH],
    ) -> Result<Self, Invalid> {
        let rounded = value.round(negative, options, output)?;
        Ok(Self {
            options,
            negative,
            amount: Amount::Finite(rounded),
        })
    }

    /// Visit localized (type, value) pairs in display order. A failed
    /// visitor stops immediately and its terminal fault is preserved.
    pub fn parts<E>(
        &self,
        mut emit: impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let style = self.options.style;
        let system = self.options.system;
        let suffix = system == System::Arab;
        let show_sign = self.show_sign();
        let parentheses = show_sign
            && self.negative
            && !suffix
            && matches!(
                style,
                Style::Currency { sign: CurrencySign::Accounting, display, .. }
                if display != CurrencyDisplay::Name
            );
        if show_sign {
            if parentheses {
                emit("literal", "(")?;
            } else if self.negative {
                self.sign("minusSign", "-", &mut emit)?;
            } else {
                self.sign("plusSign", "+", &mut emit)?;
            }
        }
        let symbol = if let Style::Currency {
            ref code, display, ..
        } = style
            && display != CurrencyDisplay::Name
        {
            let code = code.code().ok_or(Fault::InvalidState)?;
            Some(match (display, number_data::Currency::get(code)) {
                (CurrencyDisplay::Symbol, Some(data)) => data.symbol,
                (CurrencyDisplay::NarrowSymbol, Some(data)) => data.narrow,
                _ => code,
            })
        } else {
            None
        };
        if let Some(symbol) = symbol
            && !suffix
        {
            emit("currency", symbol)?;
            // English currency spacing separates alphabetic prefixes
            // from digits, including a code used for an unknown symbol.
            if matches!(self.amount, Amount::Finite(_))
                && symbol.chars().next_back().is_some_and(char::is_alphabetic)
            {
                emit("literal", "\u{a0}")?;
            }
        }
        match self.amount {
            Amount::Nan => emit("nan", "NaN")?,
            Amount::Infinity => emit("infinity", "∞")?,
            Amount::Finite(n) => self.finite(n, &mut emit)?,
        }
        if let Some(symbol) = symbol
            && suffix
        {
            emit("literal", "\u{a0}")?;
            emit("currency", symbol)?;
        }
        let one = matches!(self.amount, Amount::Finite(n)
            if n.digits == b"1" && n.exponent == 0 && n.power == 0 && n.fraction == 0);
        match style {
            Style::Percent => {
                if matches!(system, System::Arab | System::Arabext) {
                    emit("percentSign", "٪")?;
                    if system == System::Arab {
                        emit("literal", "\u{61c}")?;
                    }
                } else {
                    emit("percentSign", "%")?;
                }
            }
            Style::Currency {
                code,
                display: CurrencyDisplay::Name,
                ..
            } => {
                let code = code.code().ok_or(Fault::InvalidState)?;
                let label = match number_data::Currency::get(code) {
                    Some(data) if one => data.one,
                    Some(data) => data.other,
                    None => code,
                };
                emit("literal", " ")?;
                emit("currency", label)?;
            }
            Style::Unit { unit, display } => {
                let mut buffer = [0; LABEL_WIDTH];
                let label =
                    unit_label(unit, display, one, &mut buffer).ok_or(Fault::InvalidState)?;
                let text = if let Some(word) = label.strip_prefix(' ') {
                    emit("literal", " ")?;
                    word
                } else {
                    label
                };
                emit("unit", text)?;
            }
            Style::Decimal | Style::Currency { .. } => {}
        }
        if parentheses {
            emit("literal", ")")?;
        }
        Ok(())
    }

    /// Range endpoints use identical options. Normalized digits, visible
    /// precision, notation exponent and sign determine the displayed text.
    pub fn same_display(&self, other: &Self) -> bool {
        self.options == other.options
            && self.amount == other.amount
            && (self.negative == other.negative || (!self.show_sign() && !other.show_sign()))
    }

    pub const fn is_nan(&self) -> bool {
        matches!(self.amount, Amount::Nan)
    }

    fn show_sign(&self) -> bool {
        let zero = match self.amount {
            Amount::Nan => true,
            Amount::Infinity => false,
            Amount::Finite(n) => n.digits == b"0",
        };
        match self.options.sign {
            Sign::Auto => self.negative,
            Sign::Always => true,
            Sign::Negative => self.negative && !zero,
            Sign::Never => false,
            Sign::ExceptZero => !zero,
        }
    }

    // CLDR's root Arabic and extended Arabic decimal symbols carry
    // directionality marks. These have their own literal part type.
    fn sign<E>(
        &self,
        kind: &'static str,
        text: &str,
        emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let system = self.options.system;
        if system == System::Arab {
            emit("literal", "\u{61c}")?;
        } else if system == System::Arabext {
            emit("literal", "\u{200e}")?;
        }
        emit(kind, text)?;
        if system == System::Arabext {
            emit("literal", "\u{200e}")?;
        }
        Ok(())
    }

    fn digits<E>(
        &self,
        kind: &'static str,
        ascii: &[u8],
        emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let system = self.options.system;
        if system == System::Latn {
            return emit(
                kind,
                str::from_utf8(ascii).map_err(|_| Fault::InvalidState)?,
            );
        }
        let mut utf8 = [0; WIDTH * 4];
        let text = system.write(ascii, &mut utf8).ok_or(Fault::InvalidState)?;
        emit(kind, text)
    }

    fn finite<E>(
        &self,
        number: Rounded<'_>,
        emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        // At most 311 integer plus 100 fraction digits, or (for tiny
        // magnitudes) 21 integer plus 344 fractional places.
        let places = number.exponent.saturating_add(1);
        let integer = places.max(i32::from(self.options.digits.integer()));
        let leading =
            usize::try_from(integer.saturating_sub(places)).map_err(|_| Fault::InvalidState)?;
        let integer = usize::try_from(integer).map_err(|_| Fault::InvalidState)?;
        let width = integer
            .checked_add(usize::from(number.fraction))
            .ok_or(Fault::Overflow)?;
        let mut text = [b'0'; WIDTH];
        let digits = text.get_mut(..width).ok_or(Fault::InvalidState)?;
        let dest = digits
            .get_mut(leading..)
            .and_then(|tail| tail.get_mut(..number.digits.len()))
            .ok_or(Fault::InvalidState)?;
        dest.copy_from_slice(number.digits);
        let (whole, fraction) = digits
            .split_at_checked(integer)
            .ok_or(Fault::InvalidState)?;
        let groups = self.options.grouping.separators(integer);
        let leader = integer.saturating_sub(groups.saturating_mul(3));
        let (first, rest) = whole.split_at_checked(leader).ok_or(Fault::InvalidState)?;
        let arabic = matches!(self.options.system, System::Arab | System::Arabext);
        self.digits("integer", first, emit)?;
        for group in rest.chunks(3) {
            emit("group", if arabic { "٬" } else { "," })?;
            self.digits("integer", group, emit)?;
        }
        if !fraction.is_empty() {
            emit("decimal", if arabic { "٫" } else { "." })?;
            self.digits("fraction", fraction, emit)?;
        }
        match self.options.notation {
            Notation::Standard => {}
            Notation::Scientific | Notation::Engineering => {
                let separator = if self.options.system == System::Arab {
                    "اس"
                } else if self.options.system == System::Arabext {
                    "×۱۰^"
                } else {
                    "E"
                };
                emit("exponentSeparator", separator)?;
                if number.power < 0 {
                    self.sign("exponentMinusSign", "-", emit)?;
                }
                let mut digits = [0; 3];
                self.digits(
                    "exponentInteger",
                    exponent(number.power, &mut digits)?.as_bytes(),
                    emit,
                )?;
            }
            Notation::Compact(display) => {
                let (short, long) = match number.power {
                    0 => return Ok(()),
                    3 => ("K", "thousand"),
                    6 => ("M", "million"),
                    9 => ("B", "billion"),
                    12 => ("T", "trillion"),
                    _ => return Err(Fault::InvalidState),
                };
                match display {
                    CompactDisplay::Short => emit("compact", short)?,
                    CompactDisplay::Long => {
                        emit("literal", " ")?;
                        emit("compact", long)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Amount<'a> {
    Nan,
    Infinity,
    Finite(Rounded<'a>),
}

fn unit_label(
    unit: Unit,
    display: UnitDisplay,
    one: bool,
    output: &mut [u8; LABEL_WIDTH],
) -> Option<&str> {
    let patterns = |name: &str| -> Option<&'static Patterns> {
        let data = number_data::Unit::get(name)?;
        Some(match display {
            UnitDisplay::Short => &data.short,
            UnitDisplay::Narrow => &data.narrow,
            UnitDisplay::Long => &data.long,
        })
    };
    let label = |p: &Patterns| if one { p.one } else { p.other };
    let mut name = [0; UNIT_WIDTH];
    if let Some(complete) = patterns(unit.identifier(&mut name)?) {
        return Some(label(complete));
    }
    let (first, last) = unit.names()?;
    let first = label(patterns(first)?);
    let last = patterns(last?)?;
    let (separator, denominator) = if let Some(per) = last.per {
        ("", per)
    } else {
        let separator = if display == UnitDisplay::Long {
            " per "
        } else {
            "/"
        };
        (separator, last.one.trim_start())
    };
    let mut end = 0_usize;
    for text in [first, separator, denominator] {
        let start = end;
        end = end.checked_add(text.len())?;
        output.get_mut(start..end)?.copy_from_slice(text.as_bytes());
    }
    str::from_utf8(output.get(..end)?).ok()
}

fn exponent<E>(power: i32, output: &mut [u8; 3]) -> Result<&str, Fault<E>> {
    let mut magnitude = power.unsigned_abs();
    let mut digits = output.iter_mut().rev();
    loop {
        let unit = u8::try_from(magnitude.rem_euclid(10)).map_err(|_| Fault::InvalidState)?;
        *digits.next().ok_or(Fault::InvalidState)? = b'0'.saturating_add(unit);
        magnitude = magnitude.div_euclid(10);
        if magnitude == 0 {
            break;
        }
    }
    let start = digits.len();
    str::from_utf8(output.get(start..).ok_or(Fault::InvalidState)?).map_err(|_| Fault::InvalidState)
}
