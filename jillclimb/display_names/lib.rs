//! ECMA-402 English display names with canonical code fallback.
#![forbid(unsafe_code)]
#![no_std]

use core::iter::once;

use canonical_tag::{Error, canonicalize};
use display_style::{Fallback, Kind, LanguageDisplay, Settings, Style};
use language_tag::{LanguageField, LanguageTag, is_well_formed_type};
use number_unit::Currency;

const TABLES: Tables = include!("tables.in");
const DASH: u16 = 0x2d;

/// Only well-formed codes without a translation can yield undefined.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Name {
    Text(usize),
    Undefined,
    InvalidCode,
}

struct Tables {
    languages: Names,
    regions: Names,
    scripts: Names,
    standalone: Names,
    variants: Names,
    calendars: Names,
    fields: Names,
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

struct Writer<'a, F> {
    output: Option<&'a mut [u16]>,
    length: usize,
    step: F,
}

impl<E, F> Writer<'_, F>
where
    F: FnMut() -> Result<(), E>,
{
    fn append(&mut self, units: impl Iterator<Item = u16>) -> Result<(), Error<E>> {
        for unit in units {
            (self.step)().map_err(Error::Step)?;
            if let Some(storage) = &mut self.output {
                *storage.get_mut(self.length).ok_or(Error::Capacity)? = unit;
            }
            self.length = self.length.checked_add(1).ok_or(Error::Overflow)?;
        }
        Ok(())
    }

    fn language(
        &mut self,
        input: &[u16],
        settings: Settings,
        display: LanguageDisplay,
    ) -> Result<Name, Error<E>> {
        let Some(tag) = LanguageTag::parse(input, &mut self.step).map_err(Error::Step)? else {
            return Ok(Name::InvalidCode);
        };
        if !tag.extensions().is_empty() {
            return Ok(Name::InvalidCode);
        }
        let length = canonicalize(tag, None, &mut self.step)?;
        // The table bounds the set of translated identifiers. Arbitrarily
        // long, valid codes still get the full canonical fallback.
        if length > TABLES.language_width {
            if settings.fallback == Fallback::None {
                return Ok(Name::Undefined);
            }
            if let Some(output) = self.output.take() {
                canonicalize(tag, Some(output), &mut self.step)?;
            }
            return Ok(Name::Text(length));
        }
        let mut buffer = [0; TABLES.language_width];
        let code = buffer.get_mut(..length).ok_or(Error::Capacity)?;
        canonicalize(tag, Some(code), &mut self.step)?;
        let tag = LanguageTag::parse(code, &mut self.step)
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
        let mut label = TABLES.languages.find(style, &language);
        if display == LanguageDisplay::Dialect {
            // Every compound English name in this release consumes at
            // most one subtag. Script precedes region in LDML lookup.
            for part in [&mut script, &mut region] {
                if let Some(raw) = *part {
                    let key = language
                        .clone()
                        .chain(once(DASH))
                        .chain(raw.iter().copied().map(lower));
                    if let Some(name) = TABLES.languages.find(style, &key) {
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
            .map(|code| (&TABLES.scripts, code))
            .chain(region.into_iter().map(|code| (&TABLES.regions, code)))
            .chain(variants.map(|code| (&TABLES.variants, code)));
        // Discover missing components before writing any part of the name.
        // In particular, a canonical fallback may be shorter than a label.
        for (names, code) in parts.clone() {
            (self.step)().map_err(Error::Step)?;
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
            self.append(if first { " (" } else { ", " }.encode_utf16())?;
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
    mut step: impl FnMut() -> Result<(), E>,
) -> Result<Name, Error<E>> {
    step().map_err(Error::Step)?;
    let mut writer = Writer {
        output,
        length: 0,
        step,
    };
    let key = input.iter().copied().map(lower);
    let style = settings.style;
    let label = match settings.kind {
        Kind::Language(display) => return writer.language(input, settings, display),
        Kind::Region => {
            if !LanguageField::Region
                .accepts(input, &mut writer.step)
                .map_err(Error::Step)?
            {
                return Ok(Name::InvalidCode);
            }
            TABLES.regions.find(style, &key)
        }
        Kind::Script => {
            if !LanguageField::Script
                .accepts(input, &mut writer.step)
                .map_err(Error::Step)?
            {
                return Ok(Name::InvalidCode);
            }
            TABLES
                .standalone
                .find(style, &key)
                .or_else(|| TABLES.scripts.find(style, &key))
        }
        Kind::Calendar => {
            if !is_well_formed_type(input, &mut writer.step).map_err(Error::Step)? {
                return Ok(Name::InvalidCode);
            }
            TABLES.calendars.find(style, &key)
        }
        Kind::DateTimeField => {
            let Some(field) = TABLES.fields.find(style, &input.iter().copied()) else {
                return Ok(Name::InvalidCode);
            };
            Some(field)
        }
        Kind::Currency => {
            let Some(currency) = Currency::parse(input) else {
                return Ok(Name::InvalidCode);
            };
            let code = currency.code().ok_or(Error::Overflow)?;
            number_data::Currency::get(code).map(|currency| currency.display)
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
