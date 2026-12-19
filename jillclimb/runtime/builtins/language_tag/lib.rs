//! ECMA-402 `IsWellFormedLanguageTag`, using the Unicode BCP 47 locale grammar.

#![no_std]

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

const HYPHEN: u16 = 0x2d;
const WEEKDAYS: [[u8; 3]; 7] = [
    *b"mon", *b"tue", *b"wed", *b"thu", *b"fri", *b"sat", *b"sun",
];

/// A running guest can park between subtags or comparisons. Tools
/// and snapshot validation instead supply a non-suspending debit.
pub trait Work {
    type Error;

    fn tick(&mut self) -> Result<(), Self::Error>;

    fn step(&mut self) -> impl Future<Output = Result<(), Self::Error>>;
}

/// Explicit non-suspending work for synchronous locale entry points.
pub struct Immediate<F>(pub F);

impl<E, F> Work for Immediate<F>
where
    F: FnMut() -> Result<(), E>,
{
    type Error = E;

    fn tick(&mut self) -> Result<(), E> {
        (self.0)()
    }

    async fn step(&mut self) -> Result<(), Self::Error> {
        self.tick()
    }
}

/// A well-formed tag. Subtags retain the caller's spelling and order.
#[derive(Clone, Copy, Debug)]
pub struct LanguageTag<'a> {
    base: LanguageId<'a>,
    extensions: &'a [u16],
}

impl<'a> LanguageTag<'a> {
    /// Debit work for scans, including rescans for duplicate variants.
    /// A failed debit is terminal. Malformed tags return `Ok(None)`.
    pub fn parse<E>(
        units: &'a [u16],
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        synchronous(Self::parse_with(units, &mut Immediate(step))).unwrap_or(Ok(None))
    }

    pub async fn parse_with<E>(
        units: &'a [u16],
        step: &mut impl Work<Error = E>,
    ) -> Result<Option<Self>, E> {
        step.step().await?;
        if units.last() == Some(&HYPHEN) {
            return Ok(None);
        }
        let mut subtags = Subtags(units);
        let Some(base) = pin!(subtags.language_id(step)).await? else {
            return Ok(None);
        };
        let extensions = subtags.0;
        let mut seen = 0_u128;
        loop {
            if subtags.0.is_empty() {
                return Ok(Some(Self { base, extensions }));
            }
            step.step().await?;
            let Some([unit]) = subtags.take_if(|s| s.len() == 1) else {
                return Ok(None);
            };
            let singleton = lower(*unit);
            let Some(mask) = 1_u128.checked_shl(u32::from(singleton)) else {
                return Ok(None);
            };
            if seen & mask != 0 {
                return Ok(None);
            }
            seen |= mask;
            if singleton == u16::from(b'x') {
                // Every subsequent subtag, including any singleton, is private.
                if !pin!(subtags.consume(|_| true, step)).await? || !subtags.0.is_empty() {
                    return Ok(None);
                }
            } else if singleton == u16::from(b't') {
                if !pin!(subtags.transformed(step)).await? {
                    return Ok(None);
                }
            } else if singleton == u16::from(b'u') {
                if !pin!(subtags.consume(unicode_field, step)).await? {
                    return Ok(None);
                }
            } else if !pin!(subtags.consume(|s| s.len() >= 2, step)).await? {
                return Ok(None);
            }
        }
    }

    /// The first matching keyword in the Unicode extension, in its original
    /// spelling. An empty value is distinct from an absent keyword.
    pub fn keyword<E>(
        &self,
        key: Keyword,
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<&'a [u16]>, E> {
        self.unicode_value(key.name(), step)
    }

    /// Region prefix of a syntactically valid Unicode subdivision ID.
    /// ECMA-402 tests its grammar independently of registry membership.
    pub fn subdivision<E>(
        &self,
        key: RegionKey,
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<&'a [u16]>, E> {
        let name = match key {
            RegionKey::Subdivision => *b"sd",
            RegionKey::Override => *b"rg",
        };
        let Some(text) = self.unicode_value(name, step)? else {
            return Ok(None);
        };
        for width in [2, 3] {
            if let Some((code, suffix)) = text.split_at_checked(width)
                && region(code)
                && (1..=4).contains(&suffix.len())
                && suffix.iter().all(|&u| letter(u) || digit(u))
            {
                return Ok(Some(code));
            }
        }
        Ok(None)
    }

    fn unicode_value<E>(
        &self,
        key: [u8; 2],
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<&'a [u16]>, E> {
        let mut subtags = Subtags(self.extensions);
        let mut unicode = false;
        let name = key.map(u16::from);
        step()?;
        while let Some(tag) = subtags.take_if(|_| true) {
            step()?;
            if let [singleton] = tag {
                if unicode || lower(*singleton) == u16::from(b'x') {
                    break;
                }
                unicode = lower(*singleton) == u16::from(b'u');
            } else if unicode && tag.iter().copied().map(lower).eq(name) {
                let start = subtags.0;
                while subtags.take_if(|s| s.len() >= 3).is_some() {
                    step()?;
                }
                let Some(value) = start.get(..start.len().saturating_sub(subtags.0.len())) else {
                    return Ok(None);
                };
                return Ok(Some(value.strip_suffix(&[HYPHEN]).unwrap_or(value)));
            }
        }
        Ok(None)
    }
    pub const fn language(&self) -> &'a [u16] {
        self.base.language
    }

    pub const fn script(&self) -> Option<&'a [u16]> {
        self.base.script
    }

    pub const fn region(&self) -> Option<&'a [u16]> {
        self.base.region
    }

    /// Hyphen-separated variants, without an initial separator.
    pub const fn variants(&self) -> &'a [u16] {
        self.base.variants
    }

    /// Hyphen-separated extensions, including private use and their singletons.
    pub const fn extensions(&self) -> &'a [u16] {
        self.extensions
    }
}

/// A base name can also occur inside a transformed extension. Its
/// trailing subtags still belong to the enclosing grammar.
#[derive(Clone, Copy, Debug)]
struct LanguageId<'a> {
    language: &'a [u16],
    script: Option<&'a [u16]>,
    region: Option<&'a [u16]>,
    variants: &'a [u16],
}

#[derive(Clone, Copy)]
struct Subtags<'a>(&'a [u16]);

impl<'a> Subtags<'a> {
    /// Every accepted subtag contains one to eight ASCII alphanumerics.
    /// Bound even failed lookahead on arbitrarily long malformed input.
    fn take_if(&mut self, test: impl FnOnce(&[u16]) -> bool) -> Option<&'a [u16]> {
        let prefix = self.0.get(..9).unwrap_or(self.0);
        let head = prefix.split(|&unit| unit == HYPHEN).next()?;
        if head.is_empty()
            || head.len() > 8
            || !head.iter().all(|&unit| letter(unit) || digit(unit))
            || !test(head)
        {
            return None;
        }
        let tail = self.0.get(head.len()..)?;
        self.0 = tail.strip_prefix(&[HYPHEN]).unwrap_or(tail);
        Some(head)
    }

    async fn consume<E>(
        &mut self,
        test: impl Fn(&[u16]) -> bool,
        step: &mut impl Work<Error = E>,
    ) -> Result<bool, E> {
        let mut any = false;
        while self.take_if(&test).is_some() {
            step.step().await?;
            any = true;
        }
        Ok(any)
    }

    async fn language_id<E>(
        &mut self,
        step: &mut impl Work<Error = E>,
    ) -> Result<Option<LanguageId<'a>>, E> {
        let Some(language) = self.take_if(language) else {
            return Ok(None);
        };
        let script = self.take_if(script);
        let region = self.take_if(region);
        let Some(variants) = pin!(self.variants(step)).await? else {
            return Ok(None);
        };
        Ok(Some(LanguageId {
            language,
            script,
            region,
            variants,
        }))
    }

    async fn variants<E>(
        &mut self,
        step: &mut impl Work<Error = E>,
    ) -> Result<Option<&'a [u16]>, E> {
        let start = *self;
        let mut variants: &[u16] = &[];
        let mut last: &[u16] = &[];
        let mut ordered = true;
        while let Some(current) = self.take_if(variant) {
            step.step().await?;
            // Canonical locale records are already sorted. In that
            // case checking the immediate predecessor suffices.
            if ordered {
                match last
                    .iter()
                    .copied()
                    .map(lower)
                    .cmp(current.iter().copied().map(lower))
                {
                    core::cmp::Ordering::Less => last = current,
                    core::cmp::Ordering::Equal => return Ok(None),
                    core::cmp::Ordering::Greater => ordered = false,
                }
            }
            if !ordered {
                for other in variants.split(|&unit| unit == HYPHEN) {
                    step.step().await?;
                    if current
                        .iter()
                        .copied()
                        .map(lower)
                        .eq(other.iter().copied().map(lower))
                    {
                        return Ok(None);
                    }
                }
            }
            let Some(prefix) = start.0.get(..start.0.len().saturating_sub(self.0.len())) else {
                return Ok(None);
            };
            variants = prefix.strip_suffix(&[HYPHEN]).unwrap_or(prefix);
        }
        Ok(Some(variants))
    }

    async fn transformed<E>(&mut self, step: &mut impl Work<Error = E>) -> Result<bool, E> {
        // A tkey ends in a digit and cannot be a language or region.
        let mut lookahead = *self;
        if lookahead.take_if(transform_key).is_none() {
            step.step().await?;
            if pin!(self.language_id(step)).await?.is_none() {
                return Ok(false);
            }
        }
        while self.take_if(transform_key).is_some() {
            step.step().await?;
            if !pin!(self.consume(|s| s.len() >= 3, step)).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Components that can be supplied separately to `Intl.Locale`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LanguageField {
    Language,
    Script,
    Region,
    Variants,
}

impl LanguageField {
    pub fn accepts<E>(self, text: &[u16], step: impl FnMut() -> Result<(), E>) -> Result<bool, E> {
        synchronous(self.accepts_with(text, &mut Immediate(step))).unwrap_or(Ok(false))
    }

    pub async fn accepts_with<E>(
        self,
        text: &[u16],
        step: &mut impl Work<Error = E>,
    ) -> Result<bool, E> {
        step.step().await?;
        Ok(match self {
            Self::Language => language(text),
            Self::Script => script(text),
            Self::Region => region(text),
            Self::Variants => {
                let mut tags = Subtags(text);
                !text.is_empty()
                    && text.last() != Some(&HYPHEN)
                    && pin!(tags.variants(step)).await?.is_some()
                    && tags.0.is_empty()
            }
        })
    }
}

/// Unicode locale extension keys used by Intl services.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Keyword {
    Calendar,
    HourCycle,
    NumberingSystem,
    Collation,
    CaseFirst,
    Numeric,
    FirstDayOfWeek,
}

impl Keyword {
    pub const fn name(self) -> [u8; 2] {
        match self {
            Self::Calendar => *b"ca",
            Self::HourCycle => *b"hc",
            Self::NumberingSystem => *b"nu",
            Self::Collation => *b"co",
            Self::CaseFirst => *b"kf",
            Self::Numeric => *b"kn",
            Self::FirstDayOfWeek => *b"fw",
        }
    }
}

/// Unicode locale extension keys that carry a subdivision ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegionKey {
    Subdivision,
    Override,
}

/// Only for operations supplied with a synchronous callback. The
/// blanket implementation above never parks. Do not retry a suspension.
pub fn synchronous<T>(operation: impl Future<Output = T>) -> Option<T> {
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

/// Recognize the numeric spellings in ECMA-402 `WeekdayToUValue`.
/// Preserve any other input so the caller can check its Unicode type.
pub fn weekday_name(text: &[u16]) -> Option<[u8; 3]> {
    let [digit] = text else { return None };
    if *digit == 0x30 {
        return WEEKDAYS.last().copied();
    }
    let index = digit.checked_sub(0x31)?;
    WEEKDAYS.get(usize::from(index)).copied()
}

/// Return the ISO day number of a canonical Unicode First Day Identifier.
pub fn weekday_number(text: &[u16]) -> Option<u8> {
    for (day, name) in (1..=7).zip(WEEKDAYS) {
        if name.map(u16::from) == text {
            return Some(day);
        }
    }
    None
}

/// A Unicode BCP 47 type contains one or more ASCII alphanumeric subtags
/// of length 3 to 8, separated by single hyphens.
pub fn is_well_formed_type<E>(
    input: &[u16],
    step: impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    synchronous(type_with(input, &mut Immediate(step))).unwrap_or(Ok(false))
}

pub async fn type_with<E>(input: &[u16], step: &mut impl Work<Error = E>) -> Result<bool, E> {
    step.step().await?;
    if input.last() == Some(&HYPHEN) {
        return Ok(false);
    }
    let mut subtags = Subtags(input);
    Ok(pin!(subtags.consume(|s| s.len() >= 3, step)).await? && subtags.0.is_empty())
}

fn language(units: &[u16]) -> bool {
    matches!(units.len(), 2 | 3 | 5..=8) && letters(units)
}

fn script(units: &[u16]) -> bool {
    units.len() == 4 && letters(units)
}

fn region(units: &[u16]) -> bool {
    match units.len() {
        2 => letters(units),
        3 => units.iter().copied().all(digit),
        _ => false,
    }
}

const fn variant(units: &[u16]) -> bool {
    units.len() >= 5 || matches!(units, [first, _, _, _] if digit(*first))
}

const fn unicode_field(units: &[u16]) -> bool {
    units.len() >= 3 || matches!(units, [_, second] if letter(*second))
}

const fn transform_key(units: &[u16]) -> bool {
    matches!(units, [first, second] if letter(*first) && digit(*second))
}

fn letters(units: &[u16]) -> bool {
    units.iter().copied().all(letter)
}

const fn letter(unit: u16) -> bool {
    matches!(unit, 0x41..=0x5a | 0x61..=0x7a)
}

const fn digit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39)
}

const fn lower(unit: u16) -> u16 {
    // Input contains only validated ASCII alphanumerics.
    unit | 0x20
}
