//! Resolve English Gregorian or ISO date patterns without consulting the host.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Display, Formatter, Write};

use call::ErrorKind;
use coerce::{Text, to_boolean, to_number};
use date::Time;
use date_pattern::Buffer;
use date_style::{
    Calendar, Digits, Fraction, HourCycle, Month, Name, NumberingSystem, Options, Settings, Style,
    TimeZone, ZoneName,
};
use heap::{Heap, HeapHost};
use language_tag::{Keyword, LanguageTag, is_well_formed_type};
use policy::{Budget, Fault, Resource};
use to_object::to_object;
use utf16::Writer;
use value::{StringId, Value};

pub use date_style::Mode;

// ECMA-402 CreateDateTimeFormat and Table 16. Property reading and conversion
// must stay interleaved, even when an override makes an option redundant.
const KEYS: &[(&str, Key)] = &[
    ("calendar", Key::Calendar),
    ("numberingSystem", Key::NumberingSystem),
    ("hour12", Key::Hour12),
    ("hourCycle", Key::HourCycle),
    ("timeZone", Key::TimeZone),
    ("weekday", Key::Weekday),
    ("era", Key::Era),
    ("year", Key::Year),
    ("month", Key::Month),
    ("day", Key::Day),
    ("dayPeriod", Key::DayPeriod),
    ("hour", Key::Hour),
    ("minute", Key::Minute),
    ("second", Key::Second),
    ("fractionalSecondDigits", Key::Fraction),
    ("timeZoneName", Key::ZoneName),
    ("formatMatcher", Key::Matcher),
    ("dateStyle", Key::DateStyle),
    ("timeStyle", Key::TimeStyle),
];

/// Relevant locale keywords that survived option resolution.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Locale {
    calendar: Option<Calendar>,
    hour_cycle: Option<HourCycle>,
    numbering_system: Option<NumberingSystem>,
}

impl Locale {
    pub const MAX_UNITS: usize = "en-u-ca-iso8601-hc-h24-nu-mathbold".len();

    fn requested<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: StringId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let tag = LanguageTag::parse(heap.string(id)?, &mut step)?.ok_or(Fault::InvalidState)?;
        let calendar = tag
            .keyword(Keyword::Calendar, &mut step)?
            .and_then(Calendar::parse);
        let hour_cycle = tag
            .keyword(Keyword::HourCycle, &mut step)?
            .and_then(HourCycle::parse);
        let numbering_system = tag
            .keyword(Keyword::NumberingSystem, &mut step)?
            .and_then(NumberingSystem::parse);
        Ok(Self {
            calendar,
            hour_cycle,
            numbering_system,
        })
    }
}

impl Display for Locale {
    fn fmt(&self, out: &mut Formatter<'_>) -> fmt::Result {
        out.write_str("en")?;
        if *self != Self::default() {
            out.write_str("-u")?;
        }
        if let Some(calendar) = self.calendar {
            write!(out, "-ca-{}", calendar.name())?;
        }
        if let Some(cycle) = self.hour_cycle {
            write!(out, "-hc-{}", cycle.name())?;
        }
        if let Some(system) = self.numbering_system {
            write!(out, "-nu-{}", system.name())?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resolved {
    pub locale: Locale,
    pub options: Options,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Key {
    Calendar,
    NumberingSystem,
    Hour12,
    HourCycle,
    TimeZone,
    Weekday,
    Era,
    Year,
    Month,
    Day,
    DayPeriod,
    Hour,
    Minute,
    Second,
    Fraction,
    ZoneName,
    Matcher,
    DateStyle,
    TimeStyle,
}

struct Request {
    locale: Locale,
    settings: Settings,
    hour12: Option<bool>,
}

impl Request {
    fn new(locale: Locale) -> Self {
        let settings = Settings {
            calendar: locale.calendar.unwrap_or(Calendar::Gregorian),
            hour_cycle: locale.hour_cycle.unwrap_or(HourCycle::H12),
            numbering_system: locale.numbering_system.unwrap_or_default(),
            ..Settings::default()
        };
        Self {
            locale,
            settings,
            hour12: None,
        }
    }

    fn option<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        key: Key,
        value: Value,
    ) -> Result<Result<(), ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(value, Value::Undefined) {
            return Ok(Ok(()));
        }
        if key == Key::Hour12 {
            self.hour12 = Some(to_boolean(heap, value)?);
            return Ok(Ok(()));
        }
        if key == Key::Fraction {
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(Err(ErrorKind::Type));
            };
            let Some(fraction) = Fraction::from_number(number) else {
                return Ok(Err(ErrorKind::Range));
            };
            self.settings.fields.fraction = Some(fraction);
            return Ok(Ok(()));
        }
        let Some(text) = Text::new(value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let units = text.units(heap.strings()?)?;
        if matches!(key, Key::Calendar | Key::NumberingSystem)
            && !is_well_formed_type(units, || budget.charge(host, Resource::Fuel, 1))?
        {
            return Ok(Err(ErrorKind::Range));
        }
        if key == Key::TimeZone {
            if let Some(zone) = TimeZone::parse_offset(units) {
                self.settings.time_zone = zone;
            } else if is_utc(units) {
                self.settings.time_zone = TimeZone::UTC;
            } else if units
                .first()
                .is_some_and(|u| matches!(u,0x41..=0x5a|0x61..=0x7a))
            {
                // TODO(anp) Resolve named zones against pinned IANA data.
                return Err(Fault::Unsupported);
            } else {
                return Ok(Err(ErrorKind::Range));
            }
            return Ok(Ok(()));
        }
        Ok(self.text(key, units).ok_or(ErrorKind::Range))
    }

    fn text(&mut self, key: Key, units: &[u16]) -> Option<()> {
        let fields = &mut self.settings.fields;
        match key {
            Key::Calendar => {
                // Unsupported, well-formed calendars do not override the locale.
                for calendar in [Calendar::Gregorian, Calendar::Iso] {
                    if ascii_eq(units, calendar.name()) && self.settings.calendar != calendar {
                        self.settings.calendar = calendar;
                        self.locale.calendar = None;
                    }
                }
            }
            Key::NumberingSystem => {
                if let Some(system) = NumberingSystem::parse(units)
                    && self.settings.numbering_system != system
                {
                    self.settings.numbering_system = system;
                    self.locale.numbering_system = None;
                }
            }
            Key::HourCycle => {
                let cycle = HourCycle::parse(units)?;
                if self.settings.hour_cycle != cycle {
                    self.settings.hour_cycle = cycle;
                    self.locale.hour_cycle = None;
                }
            }
            Key::Weekday => fields.weekday = Some(Name::parse(units)?),
            Key::Era => fields.era = Some(Name::parse(units)?),
            Key::Year => fields.year = Some(Digits::parse(units)?),
            Key::Month => fields.month = Some(Month::parse(units)?),
            Key::Day => fields.day = Some(Digits::parse(units)?),
            Key::DayPeriod => fields.day_period = Some(Name::parse(units)?),
            Key::Hour => fields.hour = Some(Digits::parse(units)?),
            Key::Minute => fields.minute = Some(Digits::parse(units)?),
            Key::Second => fields.second = Some(Digits::parse(units)?),
            Key::ZoneName => fields.zone_name = Some(ZoneName::parse(units)?),
            Key::DateStyle => self.settings.date_style = Some(Style::parse(units)?),
            Key::TimeStyle => self.settings.time_style = Some(Style::parse(units)?),
            Key::Matcher => {
                if units != b"basic".map(u16::from) && units != b"best fit".map(u16::from) {
                    return None;
                }
            }
            Key::TimeZone | Key::Hour12 | Key::Fraction => return None,
        }
        Some(())
    }

    fn finish(mut self, mode: Mode) -> Result<Resolved, ErrorKind> {
        if let Some(hour12) = self.hour12 {
            self.settings.hour_cycle = if hour12 {
                HourCycle::H12
            } else {
                HourCycle::H23
            };
            self.locale.hour_cycle = None;
        }
        let options = Options::resolve(self.settings, mode).map_err(|_| ErrorKind::Type)?;
        Ok(Resolved {
            locale: self.locale,
            options,
        })
    }
}

/// Read locale and option data in specification order. Guest errors stay
/// distinct from unsupported callbacks and terminal storage or policy faults.
pub async fn resolve<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    options: Value,
    mode: Mode,
) -> Result<Result<Resolved, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let locale = match locale_list::first_english(host, budget, heap, locales).await? {
        Ok(Some(id)) => Locale::requested(host, budget, heap, id)?,
        Ok(None) => Locale::default(),
        Err(error) => return Ok(Err(error)),
    };
    let mut request = Request::new(locale);
    if !matches!(options, Value::Undefined) {
        let Some(options) = to_object(host, budget, heap, options).await? else {
            return Ok(Err(ErrorKind::Type));
        };
        if let Err(error) = locale_list::matcher(host, budget, heap, options)? {
            return Ok(Err(error));
        }
        for &(name, key) in KEYS {
            let mut units = [0; "fractionalSecondDigits".len()];
            let name_units = units.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
            Writer::new(name_units)
                .write_str(name)
                .map_err(|_| Fault::InvalidState)?;
            let value = locale_list::get_option(host, budget, heap, options, name_units)?;
            if let Err(error) = request.option(host, budget, heap, key, value)? {
                return Ok(Err(error));
            }
        }
    }
    Ok(request.finish(mode))
}

/// Write a selected pattern into a host-provided guest string.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    time: Time,
    options: Options,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut buffer = Buffer::new();
    let pattern = buffer
        .render(time, options)
        .map_err(|_| Fault::InvalidState)?;
    heap.reserve(host, budget, 1, pattern.units().len()).await?;
    heap.intern(host, budget, pattern.units())
}

fn ascii_eq(units: &[u16], text: &str) -> bool {
    if units.len() != text.len() {
        return false;
    }
    units
        .iter()
        .zip(text.bytes())
        .all(|(&unit, b)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&b)))
}

fn is_utc(units: &[u16]) -> bool {
    [
        "UTC",
        "GMT",
        "Etc/UTC",
        "Etc/GMT",
        "GMT0",
        "GMT+0",
        "GMT-0",
        "Greenwich",
        "UCT",
        "Universal",
        "Zulu",
        "Etc/GMT0",
        "Etc/GMT+0",
        "Etc/GMT-0",
        "Etc/Greenwich",
        "Etc/UCT",
        "Etc/Universal",
        "Etc/Zulu",
    ]
    .into_iter()
    .any(|name| ascii_eq(units, name))
}
