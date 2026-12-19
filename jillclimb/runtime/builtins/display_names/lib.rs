//! ECMA-402 display names with canonical code fallback.
#![no_std]

use core::pin::pin;

use core::iter::once;

use jillclimb_canonical_tag::{Error, canonicalize_with};
use jillclimb_display_style::{Fallback, Kind, LanguageDisplay, Locale, Settings, Style};
use jillclimb_language_tag::{Immediate, LanguageField, LanguageTag, Work, synchronous, type_with};
use jillclimb_number_unit::Currency;

const LABELS: &Labels = &include!("tables.in");
const DASH: u16 = 0x2d;

/// Only well-formed codes without a translation can yield undefined.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Name {
    Text(usize),
    Undefined,
    InvalidCode,
}

struct Labels {
    en: Tables,
    ar: Tables,
    es: Tables,
    fr: Tables,
    language_width: usize,
}

impl Labels {
    const fn tables(&self, locale: Locale) -> &Tables {
        match locale {
            Locale::English | Locale::AmericanEnglish => &self.en,
            Locale::Arabic => &self.ar,
            Locale::Spanish => &self.es,
            Locale::French => &self.fr,
        }
    }
}

struct Tables {
    languages: Names,
    regions: Names,
    scripts: Names,
    standalone: Names,
    variants: Names,
    calendars: Names,
    fields: Names,
    currencies: &'static [(&'static str, &'static str)],
    separator: &'static str,
    language_width: usize,
}

struct Names {
    long: &'static [(&'static str, &'static str)],
    short: &'static [(&'static str, &'static str)],
    narrow: &'static [(&'static str, &'static str)],
}

impl Names {
    fn find(
        &self,
        style: Style,
        key: &(impl Iterator<Item = u16> + Clone),
    ) -> Option<&'static str> {
        for (enabled, rows) in [
            (style == Style::Narrow, self.narrow),
            (style != Style::Long, self.short),
            (true, self.long),
        ] {
            if enabled
                && let Ok(index) =
                    rows.binary_search_by(|(code, _)| code.encode_utf16().cmp(key.clone()))
            {
                return rows.get(index).map(|&(_, text)| text);
            }
        }
        None
    }
}

struct Writer<'a, 's, F> {
    labels: &'static Tables,
    output: Option<&'a mut [u16]>,
    length: usize,
    step: &'s mut F,
}

impl<E, F> Writer<'_, '_, F>
where
    F: Work<Error = E>,
{
    fn append(&mut self, units: impl Iterator<Item = u16>) -> Result<(), Error<E>> {
        for unit in units {
            self.step.tick().map_err(Error::Step)?;
            if let Some(storage) = &mut self.output {
                *storage.get_mut(self.length).ok_or(Error::Capacity)? = unit;
            }
            self.length = self.length.checked_add(1).ok_or(Error::Overflow)?;
        }
        Ok(())
    }

    async fn language(
        &mut self,
        input: &[u16],
        settings: Settings,
        display: LanguageDisplay,
    ) -> Result<Name, Error<E>> {
        let Some(tag) = pin!(LanguageTag::parse_with(input, self.step))
            .await
            .map_err(Error::Step)?
        else {
            return Ok(Name::InvalidCode);
        };
        if !tag.extensions().is_empty() {
            return Ok(Name::InvalidCode);
        }
        let length = pin!(canonicalize_with(tag, None, self.step)).await?;
        // The table bounds the set of translated identifiers. Arbitrarily
        // long, valid codes still get the full canonical fallback.
        if length > self.labels.language_width {
            if settings.fallback == Fallback::None {
                return Ok(Name::Undefined);
            }
            if let Some(output) = self.output.take() {
                pin!(canonicalize_with(tag, Some(output), self.step)).await?;
            }
            return Ok(Name::Text(length));
        }
        let mut buffer = [0; LABELS.language_width];
        let code = buffer.get_mut(..length).ok_or(Error::Capacity)?;
        pin!(canonicalize_with(tag, Some(code), self.step)).await?;
        let tag = pin!(LanguageTag::parse_with(code, self.step))
            .await
            .map_err(Error::Step)?
            .ok_or(Error::Overflow)?;
        if !self.localized(tag, display, settings.style)? {
            if settings.fallback == Fallback::None {
                return Ok(Name::Undefined);
            }
            self.append(code.iter().copied())?;
        }
        Ok(Name::Text(self.length))
    }

    fn localized(
        &mut self,
        tag: LanguageTag<'_>,
        display: LanguageDisplay,
        style: Style,
    ) -> Result<bool, Error<E>> {
        let language = tag.language().iter().copied();
        let mut script = tag.script();
        let mut region = tag.region();
        let labels = self.labels;
        let mut label = labels.languages.find(style, &language);
        if display == LanguageDisplay::Dialect {
            // Every installed compound name in this release consumes at
            // most one subtag. Script precedes region in LDML lookup.
            for part in [&mut script, &mut region] {
                if let Some(raw) = *part {
                    let key = language
                        .clone()
                        .chain(once(DASH))
                        .chain(raw.iter().copied().map(lower));
                    if let Some(name) = labels.languages.find(style, &key) {
                        label = Some(name);
                        *part = None;
                        break;
                    }
                }
            }
        }
        let Some(name) = label else { return Ok(false) };
        let variants = tag
            .variants()
            .split(|&u| u == DASH)
            .filter(|v| !v.is_empty());
        let parts = script
            .into_iter()
            .map(|code| (&labels.scripts, code))
            .chain(region.into_iter().map(|code| (&labels.regions, code)))
            .chain(variants.map(|code| (&labels.variants, code)));
        // Discover missing components before writing any part of the name.
        // In particular, a canonical fallback may be shorter than a label.
        for (names, code) in parts.clone() {
            self.step.tick().map_err(Error::Step)?;
            if names
                .find(style, &code.iter().copied().map(lower))
                .is_none()
            {
                return Ok(false);
            }
        }
        self.append(name.encode_utf16())?;
        let mut first = true;
        for (names, code) in parts {
            let text = names
                .find(style, &code.iter().copied().map(lower))
                .ok_or(Error::Overflow)?;
            self.append(if first { " (" } else { labels.separator }.encode_utf16())?;
            first = false;
            self.append(text.encode_utf16().map(|unit| match unit {
                0x28 => 0x5b,
                0x29 => 0x5d,
                _ => unit,
            }))?;
        }
        if !first {
            self.append(")".encode_utf16())?;
        }
        Ok(true)
    }
}

/// Count the exact UTF-16 length or write the same result to reserved
/// storage. Discard partial output on a meter or capacity failure.
pub fn of<E>(
    settings: Settings,
    input: &[u16],
    output: Option<&mut [u16]>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<Name, Error<E>> {
    synchronous(of_with(settings, input, output, &mut Immediate(step)))
        .unwrap_or(Err(Error::Overflow))
}

pub async fn of_with<E>(
    settings: Settings,
    input: &[u16],
    output: Option<&mut [u16]>,
    step: &mut impl Work<Error = E>,
) -> Result<Name, Error<E>> {
    step.step().await.map_err(Error::Step)?;
    let labels = LABELS.tables(settings.locale);
    let mut writer = Writer {
        labels,
        output,
        length: 0,
        step,
    };
    let key = input.iter().copied().map(lower);
    let style = settings.style;
    let label = match settings.kind {
        Kind::Language(display) => return pin!(writer.language(input, settings, display)).await,
        Kind::Region => {
            if !pin!(LanguageField::Region.accepts_with(input, writer.step))
                .await
                .map_err(Error::Step)?
            {
                return Ok(Name::InvalidCode);
            }
            labels.regions.find(style, &key)
        }
        Kind::Script => {
            if !pin!(LanguageField::Script.accepts_with(input, writer.step))
                .await
                .map_err(Error::Step)?
            {
                return Ok(Name::InvalidCode);
            }
            labels
                .standalone
                .find(style, &key)
                .or_else(|| labels.scripts.find(style, &key))
        }
        Kind::Calendar => {
            if !pin!(type_with(input, writer.step))
                .await
                .map_err(Error::Step)?
            {
                return Ok(Name::InvalidCode);
            }
            labels.calendars.find(style, &key)
        }
        Kind::DateTimeField => {
            let Some(field) = labels.fields.find(style, &input.iter().copied()) else {
                return Ok(Name::InvalidCode);
            };
            Some(field)
        }
        Kind::Currency => {
            let Some(currency) = Currency::parse(input) else {
                return Ok(Name::InvalidCode);
            };
            let code = currency.code().ok_or(Error::Overflow)?;
            if matches!(settings.locale, Locale::English | Locale::AmericanEnglish) {
                jillclimb_number_data::Currency::get(code).and_then(|currency| currency.display)
            } else {
                let rows = labels.currencies;
                match rows.binary_search_by_key(&code, |&(currency, _)| currency) {
                    Ok(index) => rows.get(index).map(|&(_, name)| name),
                    Err(_) => None,
                }
            }
        }
    };
    if let Some(name) = label {
        writer.append(name.encode_utf16())?;
    } else if settings.fallback == Fallback::None {
        return Ok(Name::Undefined);
    } else {
        let mut units = input.iter().copied();
        if settings.kind == Kind::Script
            && let Some(first) = units.next()
        {
            writer.append(once(upper(first)))?;
        }
        if matches!(settings.kind, Kind::Region | Kind::Currency) {
            writer.append(units.map(upper))?;
        } else {
            writer.append(units.map(lower))?;
        }
    }
    Ok(Name::Text(writer.length))
}

const fn lower(unit: u16) -> u16 {
    match unit {
        0x41..=0x5a => unit | 0x20,
        _ => unit,
    }
}

const fn upper(unit: u16) -> u16 {
    match unit {
        0x61..=0x7a => unit & !0x20,
        _ => unit,
    }
}
