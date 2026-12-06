//! Intl number patterns, shared by string and parts output.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::str;

use number_data::{CurrencyPattern, LABEL_WIDTH, Patterns, Placement, Table};
use number_round::{Invalid, Magnitude, Rounded, WIDTH};
use number_style::{
    CurrencyDisplay, CurrencySign, Notation, Options, PluralCategory, PluralKind, PluralLocale,
    PluralSelector, Sign, Style, UnitDisplay,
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

    /// Partition a finite Number's mathematical value, as required by
    /// `PartitionRelativeTimePattern`. Both zeros denote the same real.
    pub fn real(
        value: f64,
        options: Options,
        output: &'a mut [u8; WIDTH],
    ) -> Result<Self, Invalid> {
        let mut digits = [0; WIDTH];
        let prefix = number::exact(value, &mut digits).map_err(|_| Invalid)?;
        let magnitude = Magnitude::new(prefix.digits(), prefix.exponent(), prefix.sticky())?;
        Self::decimal(magnitude, value < 0.0, options, output)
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

    /// Round exact decimal integer digits and prepare UTF-16 fields in
    /// caller storage. Neither pass through the pattern needs to allocate.
    pub fn integer<E>(
        digits: &[u16],
        negative: bool,
        options: Options,
        output: &'a mut [u16],
        mut tick: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Self, Fault<E>> {
        let width = number_round::integer_capacity(digits.len())?;
        let (rounded, mapped) = output.split_at_mut_checked(width).ok_or(Fault::Capacity)?;
        let value = Magnitude::integer(digits, &mut tick)?;
        let rounded = value.round_into(negative, options, rounded, &mut tick)?;
        let numeral = Numeral::new(rounded, options, mapped, tick)?;
        Ok(Self {
            options,
            negative,
            amount: Amount::Integer(rounded, numeral),
        })
    }

    /// Visit localized (type, value) pairs in display order. A failed
    /// visitor stops immediately and its terminal fault is preserved.
    pub fn parts<E>(
        &self,
        mut visit: impl FnMut(&'static str, Part<'_>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let mut emit = |kind, text: &str| visit(kind, Part::Text(text));
        let style = self.options.style;
        let system = self.options.system;
        let table = Table::get(self.options.locale);
        let mut pattern = self.currency_pattern(table);
        if pattern.is_some() && self.has_compact_scale() {
            // Compact currency affixes use the locale's plain placement
            // and minus sign. Grouping keeps the original style.
            pattern = Some(&table.standard);
        }
        let mut buffer = [0; LABEL_WIDTH];
        let mut unit_after = "";
        if let Style::Unit { unit, display } = style {
            let one = self.label_is_one(table, false)?;
            let (before, after) =
                unit_label(table, unit, display, one, &mut buffer).ok_or(Fault::InvalidState)?;
            label("unit", before, &mut emit)?;
            unit_after = after;
        }
        let show_sign = self.show_sign();
        let parentheses = show_sign && self.negative && pattern.is_some_and(|p| p.parentheses);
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
            Some(match (display, table.currency(code)) {
                (CurrencyDisplay::Symbol, Some(data)) => data.symbol,
                (CurrencyDisplay::NarrowSymbol, Some(data)) => data.narrow,
                _ => code,
            })
        } else {
            None
        };
        if let (Some(symbol), Some(pattern)) = (symbol, pattern)
            && pattern.placement != Placement::Suffix
        {
            emit("currency", symbol)?;
            // The bundled non-symbol prefixes end in a letter or a
            // period. CLDR currencySpacing separates them from digits.
            if pattern.placement == Placement::SpacedPrefix
                || (matches!(self.amount, Amount::Finite(_) | Amount::Integer(..))
                    && symbol
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphabetic() || c == '.'))
            {
                emit("literal", "\u{a0}")?;
            }
        }
        match self.amount {
            Amount::Nan => emit("nan", table.nan)?,
            Amount::Infinity => emit("infinity", "∞")?,
            Amount::Finite(n) => {
                let mut units = [0; WIDTH * 2];
                let numeral = Numeral::new(n, self.options, &mut units, || Ok(()))?;
                self.finite(numeral, n.power, n.magnitude, &mut visit)?;
            }
            Amount::Integer(n, numeral) => {
                self.finite(numeral, n.power, n.magnitude, &mut visit)?
            }
        }
        let mut emit = |kind, text: &str| visit(kind, Part::Text(text));
        if let (Some(symbol), Some(pattern)) = (symbol, pattern)
            && pattern.placement == Placement::Suffix
        {
            emit("literal", "\u{a0}")?;
            emit("currency", symbol)?;
        }
        match style {
            Style::Percent => {
                if system != System::Arab && !table.percent_space.is_empty() {
                    emit("literal", table.percent_space)?;
                }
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
                let label = match table.currency(code) {
                    Some(data) if data.one != data.other && self.label_is_one(table, false)? => {
                        data.one
                    }
                    Some(data) => data.other,
                    None => code,
                };
                if !table.name_space.is_empty() {
                    emit("literal", table.name_space)?;
                }
                emit("currency", label)?;
            }
            Style::Unit { .. } => label("unit", unit_after, &mut emit)?,
            Style::Decimal | Style::Currency { .. } => {}
        }
        if parentheses {
            emit("literal", ")")?;
        }
        Ok(())
    }

    pub const fn approximately_sign(&self) -> &'static str {
        if matches!(self.options.system, System::Arab | System::Arabext) {
            "~"
        } else {
            Table::get(self.options.locale).approx
        }
    }

    pub const fn range_separator(&self) -> &'static str {
        Table::get(self.options.locale).range
    }

    const fn has_compact_scale(&self) -> bool {
        matches!(self.options.notation, Notation::Compact(_))
            && match self.amount {
                Amount::Finite(n) => n.power != 0,
                Amount::Integer(n, _) => n.power != 0,
                Amount::Nan | Amount::Infinity => false,
            }
    }

    fn currency_pattern(&self, table: &'static Table) -> Option<&'static CurrencyPattern> {
        let Style::Currency { display, sign, .. } = self.options.style else {
            return None;
        };
        if display == CurrencyDisplay::Name {
            None
        } else if self.options.system == System::Arab {
            Some(&table.arabic)
        } else if sign == CurrencySign::Accounting {
            Some(&table.accounting)
        } else {
            Some(&table.standard)
        }
    }

    fn label_is_one<E>(&self, table: &Table, mantissa: bool) -> Result<bool, Fault<E>> {
        let locale = PluralLocale::lookup(table.plural).ok_or(Fault::InvalidState)?;
        match self.amount {
            Amount::Nan | Amount::Infinity => Ok(false),
            Amount::Finite(number) => cardinal_one(locale, number, mantissa),
            Amount::Integer(number, _) => cardinal_one(locale, number, mantissa),
        }
    }

    /// Range endpoints use identical options. Normalized digits, visible
    /// precision, notation exponent and sign determine the displayed text.
    pub fn same_display<E>(
        &self,
        other: &Self,
        tick: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<bool, Fault<E>> {
        if self.options != other.options
            || (self.negative != other.negative && (self.show_sign() || other.show_sign()))
        {
            return Ok(false);
        }
        match (self.amount, other.amount) {
            (Amount::Finite(a), Amount::Finite(b)) => Ok(a == b),
            (Amount::Integer(a, _), Amount::Finite(b))
            | (Amount::Finite(b), Amount::Integer(a, _)) => same(a, b, tick),
            (Amount::Integer(a, _), Amount::Integer(b, _)) => same(a, b, tick),
            (Amount::Infinity, Amount::Infinity) | (Amount::Nan, Amount::Nan) => Ok(true),
            (Amount::Finite(_) | Amount::Integer(..), Amount::Infinity | Amount::Nan)
            | (Amount::Infinity | Amount::Nan, Amount::Finite(_) | Amount::Integer(..))
            | (Amount::Infinity, Amount::Nan)
            | (Amount::Nan, Amount::Infinity) => Ok(false),
        }
    }

    pub const fn is_nan(&self) -> bool {
        matches!(self.amount, Amount::Nan)
    }

    /// English services operating on a bounded rounded value.
    pub fn category(&self, kind: PluralKind) -> &'static str {
        let rules = PluralSelector {
            kind,
            ..PluralSelector::default()
        };
        match self.select(rules, |_| Ok::<_, Infallible>(())) {
            Ok(category) => category.name(),
            Err(never) => match never {},
        }
    }

    /// `ResolvePlural` supplies an unscaled rounded decimal. Charge for
    /// every examined position, including displayed fractional padding.
    pub fn select<E>(
        &self,
        rules: PluralSelector,
        charge: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<PluralCategory, E> {
        match self.amount {
            Amount::Nan | Amount::Infinity => Ok(PluralCategory::Other),
            Amount::Finite(number) => plural(number, rules, charge),
            Amount::Integer(number, _) => plural(number, rules, charge),
        }
    }

    fn show_sign(&self) -> bool {
        let zero = match self.amount {
            Amount::Nan => true,
            Amount::Infinity => false,
            Amount::Finite(n) => n.digits == b"0",
            Amount::Integer(n, _) => n.digits == [u16::from(b'0')],
        };
        match self.options.sign {
            Sign::Auto => self.negative,
            Sign::Always => true,
            Sign::Negative => self.negative && !zero,
            Sign::Never => false,
            Sign::ExceptZero => !zero,
        }
    }

    // The sign can have different directional literals on either side.
    fn sign<E>(
        &self,
        kind: &'static str,
        text: &str,
        emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let table = Table::get(self.options.locale);
        let signs = if self.options.system == System::Arab {
            &table.arab
        } else if self.options.system == System::Arabext {
            &table.arabext
        } else {
            return emit(kind, text);
        };
        let marks = if text == "-" { signs.minus } else { signs.plus };
        if !marks.before.is_empty() {
            emit("literal", marks.before)?;
        }
        emit(kind, text)?;
        if !marks.after.is_empty() {
            emit("literal", marks.after)?;
        }
        Ok(())
    }

    fn finite<E>(
        &self,
        numeral: Numeral<'_>,
        power: i32,
        magnitude: i32,
        visit: &mut impl FnMut(&'static str, Part<'_>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let table = Table::get(self.options.locale);
        let arabic = matches!(self.options.system, System::Arab | System::Arabext);
        let offset = numeral
            .digits
            .checked_mul(numeral.stride)
            .ok_or(Fault::Overflow)?;
        let (whole, fraction) = numeral
            .units
            .split_at_checked(offset)
            .ok_or(Fault::InvalidState)?;
        if self.options.grouping.enabled(numeral.digits, table.minimum) {
            // The rightmost group uses three digits. All groups to its
            // left use the secondary width, measured in whole digits.
            let tail = numeral.stride.checked_mul(3).ok_or(Fault::Overflow)?;
            let start = offset.checked_sub(tail).ok_or(Fault::InvalidState)?;
            let (leading, last) = whole.split_at_checked(start).ok_or(Fault::InvalidState)?;
            let secondary =
                if self.options.style == Style::Percent && self.options.system == System::Arab {
                    3
                } else {
                    self.currency_pattern(table)
                        .map_or(table.secondary, |p| p.secondary)
                };
            let width = secondary
                .checked_mul(numeral.stride)
                .ok_or(Fault::Overflow)?;
            if width == 0 {
                return Err(Fault::InvalidState);
            }
            for group in leading.rchunks(width).rev() {
                visit("integer", Part::Digits(group))?;
                visit("group", Part::Text(if arabic { "٬" } else { table.group }))?;
            }
            visit("integer", Part::Digits(last))?;
        } else {
            visit("integer", Part::Digits(whole))?;
        }
        if !fraction.is_empty() {
            visit(
                "decimal",
                Part::Text(if arabic { "٫" } else { table.decimal }),
            )?;
            visit("fraction", Part::Digits(fraction))?;
        }
        let mut emit = |kind, text: &str| visit(kind, Part::Text(text));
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
                if power < 0 {
                    self.sign("exponentMinusSign", "-", &mut emit)?;
                }
                let mut digits = [0; 10];
                let ascii = exponent(power, &mut digits)?;
                let mut mapped = [0; 40];
                let text = self
                    .options
                    .system
                    .write(ascii.as_bytes(), &mut mapped)
                    .ok_or(Fault::InvalidState)?;
                emit("exponentInteger", text)?;
            }
            Notation::Compact(_) => {
                if power != 0 {
                    let scale = number_round::compact(self.options, magnitude)
                        .ok_or(Fault::InvalidState)?;
                    let text = if scale.one != scale.other && self.label_is_one(table, true)? {
                        scale.one
                    } else {
                        scale.other
                    };
                    label("compact", text, &mut emit)?;
                }
            }
        }
        Ok(())
    }
}

/// Locale labels are UTF-8. Numeric fields may contain arbitrarily
/// many UTF-16 units, including pairs of surrogates.
#[derive(Clone, Copy, Debug)]
pub enum Part<'a> {
    Text(&'a str),
    Digits(&'a [u16]),
}

#[derive(Clone, Copy)]
enum Amount<'a> {
    Nan,
    Infinity,
    Finite(Rounded<'a>),
    Integer(Rounded<'a, u16>, Numeral<'a>),
}

/// Digits before insertion of grouping and decimal separators.
#[derive(Clone, Copy)]
struct Numeral<'a> {
    units: &'a [u16],
    digits: usize,
    stride: usize,
}

impl<'a> Numeral<'a> {
    fn new<D, E>(
        number: Rounded<'_, D>,
        options: Options,
        output: &'a mut [u16],
        mut tick: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Self, Fault<E>>
    where
        D: Copy + TryInto<u8>,
    {
        let places = number.exponent.checked_add(1).ok_or(Fault::Overflow)?;
        let integer = places.max(i32::from(options.digits.integer()));
        let leading = usize::try_from(integer.checked_sub(places).ok_or(Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)?;
        let digits = usize::try_from(integer).map_err(|_| Fault::InvalidState)?;
        let width = digits
            .checked_add(usize::from(number.fraction))
            .ok_or(Fault::Overflow)?;
        if leading
            .checked_add(number.digits.len())
            .ok_or(Fault::Overflow)?
            > width
        {
            return Err(Fault::InvalidState);
        }
        let zero = options.system.digit(0).ok_or(Fault::InvalidState)?;
        let stride = zero.len_utf16();
        let size = width.checked_mul(stride).ok_or(Fault::Overflow)?;
        let units = output.get_mut(..size).ok_or(Fault::Capacity)?;
        for (i, dest) in units.chunks_exact_mut(stride).enumerate() {
            tick()?;
            let digit =
                if let Some(&ascii) = i.checked_sub(leading).and_then(|j| number.digits.get(j)) {
                    let byte: u8 = ascii.try_into().map_err(|_| Fault::InvalidState)?;
                    let value = byte.checked_sub(b'0').ok_or(Fault::InvalidState)?;
                    options.system.digit(value).ok_or(Fault::InvalidState)?
                } else {
                    zero
                };
            if digit.len_utf16() != dest.len() {
                return Err(Fault::InvalidState);
            }
            digit.encode_utf16(dest);
        }
        Ok(Self {
            units,
            digits,
            stride,
        })
    }
}

/// Reserve a rounded ASCII field and its localized UTF-16 spelling.
pub fn integer_capacity<E>(digits: usize, options: Options) -> Result<usize, Fault<E>> {
    let width = number_round::integer_capacity(digits)?;
    let zero = options.system.digit(0).ok_or(Fault::InvalidState)?;
    width
        .checked_mul(1_usize.saturating_add(zero.len_utf16()))
        .ok_or(Fault::Overflow)
}

fn plural<D, E>(
    number: Rounded<'_, D>,
    rules: PluralSelector,
    charge: impl FnOnce(usize) -> Result<(), E>,
) -> Result<PluralCategory, E>
where
    D: Copy + Into<u16>,
{
    charge(usize::from(number.fraction).saturating_add(6))?;
    // In CLDR 49 the locales with compact-specific rules distinguish
    // unscaled values, thousands, and millions or larger powers.
    let compact = if rules.compact {
        let power = number.exponent.clamp(0, 12).div_euclid(3).saturating_mul(3);
        power.unsigned_abs()
    } else {
        0
    };
    Ok(rules.locale.select(
        rules.kind,
        number.digits,
        number.exponent,
        number.fraction,
        compact,
    ))
}

fn same<D, E>(
    left: Rounded<'_, u16>,
    right: Rounded<'_, D>,
    mut tick: impl FnMut() -> Result<(), Fault<E>>,
) -> Result<bool, Fault<E>>
where
    D: Copy + Into<u16>,
{
    if left.exponent != right.exponent
        || left.power != right.power
        || left.magnitude != right.magnitude
        || left.fraction != right.fraction
        || left.digits.len() != right.digits.len()
    {
        return Ok(false);
    }
    for (&a, &b) in left.digits.iter().zip(right.digits) {
        tick()?;
        if a != b.into() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn cardinal_one<D, E>(
    locale: PluralLocale,
    number: Rounded<'_, D>,
    mantissa: bool,
) -> Result<bool, Fault<E>>
where
    D: Copy + Into<u16>,
{
    // A compact scale describes the rounded coefficient. Measurement
    // and currency names describe the expanded quantity.
    let power = if mantissa { 0 } else { number.power };
    let exponent = number.exponent.checked_add(power).ok_or(Fault::Overflow)?;
    let places = i32::from(number.fraction)
        .checked_sub(power)
        .ok_or(Fault::Overflow)?;
    let fraction = u16::try_from(places.max(0)).map_err(|_| Fault::Overflow)?;
    let category = locale.select(
        PluralKind::Cardinal,
        number.digits,
        exponent,
        fraction,
        u32::try_from(power).unwrap_or(0),
    );
    Ok(category == PluralCategory::One)
}

fn label<E>(
    kind: &'static str,
    value: &str,
    emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    let tail = value.trim_start();
    let text = tail.trim_end();
    let before = value.strip_suffix(tail).ok_or(Fault::InvalidState)?;
    let after = tail.strip_prefix(text).ok_or(Fault::InvalidState)?;
    if !before.is_empty() {
        emit("literal", before)?;
    }
    if !text.is_empty() {
        emit(kind, text)?;
    }
    if !after.is_empty() {
        emit("literal", after)?;
    }
    Ok(())
}

fn unit_label<'a>(
    table: &Table,
    unit: Unit,
    display: UnitDisplay,
    one: bool,
    output: &'a mut [u8; LABEL_WIDTH],
) -> Option<(&'a str, &'a str)> {
    let patterns = |name: &str| -> Option<&'static Patterns> {
        let data = table.unit(name)?;
        Some(match display {
            UnitDisplay::Short => &data.short,
            UnitDisplay::Narrow => &data.narrow,
            UnitDisplay::Long => &data.long,
        })
    };
    let label = |p: &Patterns| if one { p.one } else { p.other };
    let mut name = [0; UNIT_WIDTH];
    if let Some(complete) = patterns(unit.identifier(&mut name)?) {
        let direct = label(complete);
        return Some((direct.before, direct.after));
    }
    let (first, last) = unit.names()?;
    let first = label(patterns(first)?);
    let last = patterns(last?)?.per;
    let split = last.before.len().checked_add(first.before.len())?;
    let mut end = 0_usize;
    for text in [last.before, first.before, first.after, last.after] {
        let start = end;
        end = end.checked_add(text.len())?;
        output.get_mut(start..end)?.copy_from_slice(text.as_bytes());
    }
    str::from_utf8(output.get(..end)?)
        .ok()?
        .split_at_checked(split)
}

fn exponent<E>(power: i32, output: &mut [u8; 10]) -> Result<&str, Fault<E>> {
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
