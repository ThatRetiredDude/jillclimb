//! Intl number patterns, shared by string and parts output.
#![no_std]

use core::convert::Infallible;
use core::str;

use jillclimb_number_data::{
    CurrencyPattern, LABEL_WIDTH, Label, Negative, Patterns, PercentPlacement, Placement, Symbols,
    Table,
};
use jillclimb_number_round::{Invalid, Magnitude, Rounded, WIDTH};
use jillclimb_number_style::{
    CurrencyDisplay, CurrencySign, Notation, Options, PluralCategory, PluralKind, PluralLocale,
    PluralSelector, Sign, Style, UnitDisplay,
};
use jillclimb_number_unit::{UNIT_WIDTH, Unit};
use jillclimb_numbering_system::System;
use jillclimb_policy::Fault;

pub use jillclimb_intl_part::{Part, Source};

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
        let (prefix, exponent) =
            jillclimb_number::significand(value, &mut digits).map_err(|_| Invalid)?;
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
        let prefix = jillclimb_number::exact(value, &mut digits).map_err(|_| Invalid)?;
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
        let width = jillclimb_number_round::integer_capacity(digits.len())?;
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
        self.pattern(Span::Single, |kind, part, _| visit(kind, part))
    }

    /// Equal displays use one approximate value. A unit prefix still
    /// precedes the approximately sign and the signed numeral.
    pub fn approximate_parts<E>(
        &self,
        mut visit: impl FnMut(&'static str, Part<'_>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        self.pattern(Span::Approximate, |kind, part, _| visit(kind, part))
    }

    /// Collapse shared labels around two distinct, already rounded values.
    /// Keep accounting parentheses on individually scaled amounts.
    /// A shared percent suffix need not share its endpoint signs.
    pub fn range_parts<E>(
        &self,
        end: &Self,
        visit: impl FnMut(&'static str, Part<'_>, Source) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        if self.options != end.options || self.is_nan() || end.is_nan() {
            return Err(Fault::InvalidState);
        }
        self.pattern(Span::Range(end), visit)
    }

    fn pattern<E>(
        &self,
        span: Span<'_, 'a>,
        mut visit: impl FnMut(&'static str, Part<'_>, Source) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let end = match span {
            Span::Range(other) => Some(other),
            Span::Single | Span::Approximate => None,
        };
        let table = Table::get(self.options.locale);
        let mut buffer = [0; LABEL_WIDTH];
        let mut unit_after = "";
        if let Style::Unit { unit, display } = self.options.style {
            let category = self.label_category(table, false, end)?;
            let (before, after) = unit_label(table, unit, display, category, &mut buffer)
                .ok_or(Fault::InvalidState)?;
            label("unit", before, &mut |kind, text| {
                visit(kind, Part::Text(text), Source::Shared)
            })?;
            unit_after = after;
        }

        let left = self.affixes(table)?;
        if let Some(other) = end {
            let right = other.affixes(table)?;
            let scaled = self.has_compact_scale();
            let sharing = left.sharing(right, self.symbols(), scaled || other.has_compact_scale());
            let start = if sharing == Sharing::Both {
                Source::Shared
            } else {
                Source::Start
            };
            self.prefix(left, start, &mut visit)?;
            self.numeral(Source::Start, &mut visit)?;
            if sharing == Sharing::Neither {
                self.suffix(left, start, &mut visit)?;
            }
            let separate = match sharing {
                Sharing::Neither => left != Affixes::EMPTY,
                Sharing::Suffix => right.sign != Mark::Unsigned(""),
                Sharing::Both => false,
            };
            let separator = if scaled || separate {
                table.spaced_range
            } else {
                table.range
            };
            visit("literal", Part::Text(separator), Source::Shared)?;
            if sharing != Sharing::Both {
                other.prefix(right, Source::End, &mut visit)?;
            }
            other.numeral(Source::End, &mut visit)?;
            let finish = if sharing == Sharing::Neither {
                Source::End
            } else {
                Source::Shared
            };
            other.suffix(right, finish, &mut visit)?;
        } else {
            if matches!(span, Span::Approximate) {
                let sign = self.approximately_sign();
                if !sign.is_empty() {
                    visit("approximatelySign", Part::Text(sign), Source::Shared)?;
                }
            }
            self.prefix(left, Source::Shared, &mut visit)?;
            self.numeral(Source::Shared, &mut visit)?;
            self.suffix(left, Source::Shared, &mut visit)?;
        }

        if let Style::Currency {
            ref code,
            display: CurrencyDisplay::Name,
            ..
        } = self.options.style
        {
            let code = code.code().ok_or(Fault::InvalidState)?;
            let name = if let Some(data) = table.currency(code) {
                let category = if data.varies() {
                    self.label_category(table, false, end)?
                } else {
                    PluralCategory::Other
                };
                data.name(category)
            } else {
                code
            };
            if !table.name_space.is_empty() {
                visit("literal", Part::Text(table.name_space), Source::Shared)?;
            }
            visit("currency", Part::Text(name), Source::Shared)?;
        } else {
            label("unit", unit_after, &mut |kind, text| {
                visit(kind, Part::Text(text), Source::Shared)
            })?;
        }
        Ok(())
    }

    fn numeral<E>(
        &self,
        source: Source,
        visit: &mut impl FnMut(&'static str, Part<'_>, Source) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let mut emit = |kind, data: Part<'_>| visit(kind, data, source);
        match self.amount {
            Amount::Nan => emit("nan", Part::Text(Table::get(self.options.locale).nan)),
            Amount::Infinity => emit("infinity", Part::Text("∞")),
            Amount::Finite(n) => {
                let mut units = [0; WIDTH * 2];
                let numeral = Numeral::new(n, self.options, &mut units, || Ok(()))?;
                self.finite(numeral, n.power, n.exponent, &mut emit)
            }
            Amount::Integer(n, numeral) => self.finite(numeral, n.power, n.exponent, &mut emit),
        }
    }

    fn affixes<E>(&self, table: &'static Table) -> Result<Affixes<'_>, Fault<E>> {
        let symbols = self.symbols();
        let mut pattern = self.currency_pattern();
        if let Some(base) = pattern
            && self.has_compact_scale()
            && !matches!(base.negative, Negative::Parentheses(_))
        {
            // A compact pattern can adjust regional placement. Preserve
            // the enclosing accounting pattern selected by currencySign.
            pattern = Some(symbols.compact);
        }
        let sign = if !self.show_sign() {
            Mark::Unsigned(pattern.map_or("", |p| p.unsigned))
        } else if !self.negative {
            Mark::Plus(pattern.map_or(&symbols.plus, |p| &p.plus))
        } else if let Some(pattern) = pattern {
            match &pattern.negative {
                Negative::Minus(mark) => Mark::Minus(mark),
                Negative::Parentheses(open) => Mark::Parentheses(open),
            }
        } else {
            Mark::Minus(&symbols.minus)
        };
        let symbol = match self.options.style {
            Style::Percent => Symbol::Percent(if self.options.system == System::Arab {
                PercentPlacement::Suffix
            } else {
                table.percent
            }),
            Style::Decimal
            | Style::Unit { .. }
            | Style::Currency {
                display: CurrencyDisplay::Name,
                ..
            } => Symbol::None,
            Style::Currency {
                ref code, display, ..
            } => {
                let code = code.code().ok_or(Fault::InvalidState)?;
                let text = match (display, table.currency(code)) {
                    (CurrencyDisplay::Symbol, Some(data)) => data.symbol,
                    (CurrencyDisplay::NarrowSymbol, Some(data)) => data.narrow,
                    _ => code,
                };
                let pattern = pattern.ok_or(Fault::InvalidState)?;
                // CLDR currencySpacing separates an alphabetic edge
                // or period when it would abut a finite numeral.
                let alphabetic = |edge: Option<char>| {
                    matches!(self.amount, Amount::Finite(_) | Amount::Integer(..))
                        && edge.is_some_and(|c| c.is_alphabetic() || c == '.')
                };
                match pattern.placement {
                    Placement::SpacedSuffix => Symbol::Suffix { text, spaced: true },
                    Placement::Suffix => Symbol::Suffix {
                        text,
                        spaced: alphabetic(text.chars().next()),
                    },
                    Placement::SpacedPrefix => Symbol::Prefix { text, spaced: true },
                    Placement::Prefix => Symbol::Prefix {
                        text,
                        spaced: alphabetic(text.chars().next_back()),
                    },
                }
            }
        };
        Ok(Affixes { sign, symbol })
    }

    fn prefix<E>(
        &self,
        affixes: Affixes<'_>,
        source: Source,
        visit: &mut impl FnMut(&'static str, Part<'_>, Source) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let mut emit = |kind, text: &str| visit(kind, Part::Text(text), source);
        match affixes.sign {
            Mark::Unsigned("") => {}
            Mark::Unsigned(prefix) | Mark::Parentheses(prefix) => emit("literal", prefix)?,
            Mark::Plus(marks) => sign("plusSign", "+", marks, &mut emit)?,
            Mark::Minus(marks) => sign("minusSign", "-", marks, &mut emit)?,
        }
        match affixes.symbol {
            Symbol::Prefix { text, spaced } => {
                emit("currency", text)?;
                if spaced {
                    emit("literal", "\u{a0}")?;
                }
            }
            Symbol::Percent(PercentPlacement::Prefix) => self.percent_sign(&mut emit)?,
            Symbol::None | Symbol::Suffix { .. } | Symbol::Percent(_) => {}
        }
        Ok(())
    }

    fn suffix<E>(
        &self,
        affixes: Affixes<'_>,
        source: Source,
        visit: &mut impl FnMut(&'static str, Part<'_>, Source) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let mut emit = |kind, text: &str| visit(kind, Part::Text(text), source);
        match affixes.symbol {
            Symbol::None | Symbol::Prefix { .. } | Symbol::Percent(PercentPlacement::Prefix) => {}
            Symbol::Suffix { text, spaced } => {
                if spaced {
                    emit("literal", "\u{a0}")?;
                }
                emit("currency", text)?;
            }
            Symbol::Percent(placement) => {
                if placement == PercentPlacement::SpacedSuffix {
                    emit("literal", "\u{a0}")?;
                }
                self.percent_sign(&mut emit)?;
            }
        }
        if matches!(affixes.sign, Mark::Parentheses(_)) {
            emit("literal", ")")?;
        }
        Ok(())
    }

    fn percent_sign<E>(
        &self,
        emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let text = if matches!(self.options.system, System::Arab | System::Arabext) {
            "٪"
        } else {
            "%"
        };
        sign("percentSign", text, &self.symbols().percent, emit)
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

    fn currency_pattern(&self) -> Option<&'static CurrencyPattern> {
        let Style::Currency { display, sign, .. } = self.options.style else {
            return None;
        };
        if display == CurrencyDisplay::Name {
            None
        } else if sign == CurrencySign::Accounting {
            Some(self.symbols().accounting)
        } else {
            Some(self.symbols().standard)
        }
    }

    /// A shared measurement or currency name follows the locale's
    /// cardinal range rule. Coefficients on compact scales stay separate.
    fn label_category<E>(
        &self,
        table: &Table,
        mantissa: bool,
        end: Option<&Self>,
    ) -> Result<PluralCategory, Fault<E>> {
        let locale = PluralLocale::lookup(table.plural).ok_or(Fault::InvalidState)?;
        let select = |value: &Self| match value.amount {
            Amount::Nan | Amount::Infinity => Ok(PluralCategory::Other),
            Amount::Finite(number) => cardinal(locale, number, mantissa),
            Amount::Integer(number, _) => cardinal(locale, number, mantissa),
        };
        let start = select(self)?;
        if let Some(end) = end {
            Ok(locale.range(PluralKind::Cardinal, start, select(end)?))
        } else {
            Ok(start)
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

    fn symbols(&self) -> &'static Symbols {
        let table = Table::get(self.options.locale);
        if self.options.system == System::Arab {
            &table.arab
        } else if self.options.system == System::Arabext {
            &table.arabext
        } else {
            &table.latn
        }
    }

    fn finite<E>(
        &self,
        numeral: Numeral<'_>,
        power: i32,
        position: i32,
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
                    self.currency_pattern()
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
                Part::Text(self.options.system.decimal(table.decimal)),
            )?;
            visit("fraction", Part::Digits(fraction))?;
        }
        let mut emit = |kind, text: &str| visit(kind, Part::Text(text));
        match self.options.notation {
            Notation::Standard => {}
            Notation::Scientific | Notation::Engineering => {
                let symbols = self.symbols();
                emit("exponentSeparator", symbols.exponential)?;
                if power < 0 {
                    sign("exponentMinusSign", "-", &symbols.minus, &mut emit)?;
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
                    let scale =
                        jillclimb_number_round::compact_label(self.options, power, position)
                            .ok_or(Fault::InvalidState)?;
                    let category = if scale.varies() {
                        self.label_category(table, true, None)?
                    } else {
                        PluralCategory::Other
                    };
                    label("compact", scale.label(category), &mut emit)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Span<'v, 'a> {
    Single,
    Approximate,
    Range(&'v Localized<'a>),
}

/// A bare sign always travels with its own value in a named unit range.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Affixes<'a> {
    sign: Mark,
    symbol: Symbol<'a>,
}

impl Affixes<'_> {
    const EMPTY: Self = Self {
        sign: Mark::Unsigned(""),
        symbol: Symbol::None,
    };

    fn sharing(self, other: Self, symbols: &Symbols, scaled: bool) -> Sharing {
        // A suffix separated from the numeral also applies to mixed
        // signs. Keep both minus signs to distinguish the two negatives
        // from a range ending in a positive number.
        if self.symbol == Symbol::Percent(PercentPlacement::SpacedSuffix)
            && self.symbol == other.symbol
            && (matches!(self.sign, Mark::Minus(_)) || matches!(other.sign, Mark::Minus(_)))
        {
            return Sharing::Suffix;
        }
        // Enclose each scaled amount in its own accounting parentheses.
        if self != other || (scaled && matches!(self.sign, Mark::Parentheses(_))) {
            return Sharing::Neither;
        }
        // UTS #35 recommends repeating single-code-point symbols.
        let shareable = match self.symbol {
            Symbol::None => false,
            Symbol::Suffix { text, spaced } | Symbol::Prefix { text, spaced } => {
                self.sign != Mark::Unsigned("") || spaced || text.chars().nth(1).is_some()
            }
            Symbol::Percent(placement) => {
                self.sign != Mark::Unsigned("")
                    || !symbols.percent.before.is_empty()
                    || !symbols.percent.after.is_empty()
                    || placement == PercentPlacement::SpacedSuffix
            }
        };
        if shareable {
            Sharing::Both
        } else {
            Sharing::Neither
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Sharing {
    Neither,
    Suffix,
    Both,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Mark {
    Unsigned(&'static str),
    Plus(&'static Label),
    Minus(&'static Label),
    Parentheses(&'static str),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Symbol<'a> {
    None,
    Prefix { text: &'a str, spaced: bool },
    Suffix { text: &'a str, spaced: bool },
    Percent(PercentPlacement),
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
        for (i, dest) in (0..width).zip(units.chunks_exact_mut(stride)) {
            tick()?;
            let digit =
                if let Some(&ascii) = i.checked_sub(leading).and_then(|j| number.digits.get(j)) {
                    let byte: u8 = ascii.try_into().map_err(|_| Fault::InvalidState)?;
                    let value = byte.checked_sub(b'0').ok_or(Fault::InvalidState)?;
                    options.system.digit(value).ok_or(Fault::InvalidState)?
                } else {
                    zero
                };
            let mut pair = [0; 2];
            let encoded = digit.encode_utf16(&mut pair);
            if encoded.len() != dest.len() {
                return Err(Fault::InvalidState);
            }
            dest.copy_from_slice(encoded);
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
    let width = jillclimb_number_round::integer_capacity(digits)?;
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

fn cardinal<D, E>(
    locale: PluralLocale,
    number: Rounded<'_, D>,
    mantissa: bool,
) -> Result<PluralCategory, Fault<E>>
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
    Ok(locale.select(
        PluralKind::Cardinal,
        number.digits,
        exponent,
        fraction,
        u32::try_from(power).unwrap_or(0),
    ))
}

/// Directional literals belong to neither the sign nor the numeral.
fn sign<E>(
    kind: &'static str,
    text: &str,
    marks: &Label,
    emit: &mut impl FnMut(&'static str, &str) -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    if !marks.before.is_empty() {
        emit("literal", marks.before)?;
    }
    emit(kind, text)?;
    if !marks.after.is_empty() {
        emit("literal", marks.after)?;
    }
    Ok(())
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
    category: PluralCategory,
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
    let mut name = [0; UNIT_WIDTH];
    if let Some(complete) = patterns(unit.identifier(&mut name)?) {
        let direct = complete.label(category);
        return Some((direct.before, direct.after));
    }
    let (first, last) = unit.names()?;
    let first = patterns(first)?.label(category);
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
