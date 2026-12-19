//! Resolve localized date patterns without consulting the host.

#![no_std]

use core::fmt::{self, Display, Formatter, Write};
use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_boolean, to_number};
use jillclimb_date::Moment;
use jillclimb_date_pattern::Buffer;
use jillclimb_date_style::{
    Calendar, Digits, Fraction, HourCycle, Language, Month, Name, NumberingSystem, Options,
    Settings, Style, TimeZone, ZoneName,
};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intl_option::Kind;
use jillclimb_language_tag::{Keyword, LanguageTag, is_well_formed_type};
use jillclimb_locale_request::Goal;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_utf16::Writer;
use jillclimb_value::{StringId, Value};

pub use jillclimb_date_style::Mode;

// ECMA-402 CreateDateTimeFormat and Table 16. Property reading and conversion
// must stay interleaved, even when an override makes an option redundant.
const KEYS: &[(&str, Key, Kind)] = &[
    ("localeMatcher", Key::LocaleMatcher, Kind::String),
    ("calendar", Key::Calendar, Kind::String),
    ("numberingSystem", Key::NumberingSystem, Kind::String),
    ("hour12", Key::Hour12, Kind::Raw),
    ("hourCycle", Key::HourCycle, Kind::String),
    ("timeZone", Key::TimeZone, Kind::String),
    ("weekday", Key::Weekday, Kind::String),
    ("era", Key::Era, Kind::String),
    ("year", Key::Year, Kind::String),
    ("month", Key::Month, Kind::String),
    ("day", Key::Day, Kind::String),
    ("dayPeriod", Key::DayPeriod, Kind::String),
    ("hour", Key::Hour, Kind::String),
    ("minute", Key::Minute, Kind::String),
    ("second", Key::Second, Kind::String),
    ("fractionalSecondDigits", Key::Fraction, Kind::Number),
    ("timeZoneName", Key::ZoneName, Kind::String),
    ("formatMatcher", Key::Matcher, Kind::String),
    ("dateStyle", Key::DateStyle, Kind::String),
    ("timeStyle", Key::TimeStyle, Kind::String),
];

/// Relevant locale keywords that survived option resolution.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Locale {
    language: Language,
    calendar: Option<Calendar>,
    hour_cycle: Option<HourCycle>,
    numbering_system: Option<NumberingSystem>,
}

impl Locale {
    pub const MAX_UNITS: usize = Language::MAX_UNITS
        + "-u-ca--hc-h24-nu-".len()
        + NumberingSystem::WIDTH
        + jillclimb_date_style::CALENDAR_UNITS;

    fn requested<H>(host: &H, budget: &mut Budget, units: &[u16]) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let tag = LanguageTag::parse(units, &mut step)?.ok_or(Fault::InvalidState)?;
        let calendar = tag
            .keyword(Keyword::Calendar, &mut step)?
            .and_then(Calendar::parse);
        let hour_cycle = tag
            .keyword(Keyword::HourCycle, &mut step)?
            .and_then(HourCycle::parse);
        let numbering_system = tag
            .keyword(Keyword::NumberingSystem, &mut step)?
            .and_then(NumberingSystem::parse);
        let language =
            jillclimb_intl_available::lookup(units, Language::parse).ok_or(Fault::InvalidState)?;
        Ok(Self {
            language,
            calendar,
            hour_cycle,
            numbering_system,
        })
    }
}

impl Display for Locale {
    fn fmt(&self, out: &mut Formatter<'_>) -> fmt::Result {
        out.write_str(self.language.name())?;
        if self.calendar.is_some() || self.hour_cycle.is_some() || self.numbering_system.is_some() {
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
    options: Options,
    calendar: bool,
    hour_cycle: bool,
    numbering_system: bool,
}

impl Resolved {
    pub const fn options(self) -> Options {
        self.options
    }

    /// Construct the spelling from the renderer's own settings.
    /// A temporary Date or Temporal request has no persistent representation.
    pub fn constructor(self) -> Option<Constructor> {
        let settings = self.options.constructor_request()?;
        Some(Constructor {
            options: self.options,
            locale: Locale {
                language: settings.language,
                calendar: self.calendar.then_some(settings.calendar),
                hour_cycle: self.hour_cycle.then_some(settings.hour_cycle),
                numbering_system: self.numbering_system.then_some(settings.numbering_system),
            },
        })
    }
}

/// Only an admitted constructor request may publish persistent slots.
pub struct Constructor {
    options: Options,
    locale: Locale,
}

impl Constructor {
    pub const fn parts(self) -> (Locale, Options) {
        (self.locale, self.options)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Key {
    LocaleMatcher,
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

/// Locale and option getters run on guest frames. Only a completed
/// request yields immutable settings.
#[derive(Clone, Copy, Debug)]
pub enum Step {
    Ready(Resolved),
    Invoke(CallStep<Resume>),
}

impl Step {
    const fn error(kind: ErrorKind) -> Self {
        Self::Invoke(CallStep::Complete(BuiltinStep::Error(kind)))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    List(jillclimb_locale_request::Resume, Value, Mode),
    Option(Reader, jillclimb_intl_option::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Reader {
    request: Request,
    source: jillclimb_intl_option::Options,
    mode: Mode,
    index: usize,
}

impl Reader {
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut pending: Option<jillclimb_intl_option::Step>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(&(name, key, kind)) = KEYS.get(self.index) {
            // A ZonedDateTime supplies its own zone. Read the option once
            // and reject a defined override before any ToString effects.
            let reject_zone = self.mode == Mode::Zoned && key == Key::TimeZone;
            let kind = if reject_zone { Kind::Raw } else { kind };
            let step = if let Some(reply) = pending.take() {
                reply
            } else {
                let mut units = [0; "fractionalSecondDigits".len()];
                let units = units.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
                Writer::new(units)
                    .write_str(name)
                    .map_err(|_| Fault::InvalidState)?;
                pin!(self.source.read(host, budget, heap, units, kind)).await?
            };
            match step {
                jillclimb_intl_option::Step::Ready(None) => {}
                jillclimb_intl_option::Step::Ready(Some(value)) => {
                    if reject_zone {
                        return Ok(Step::error(ErrorKind::Type));
                    }
                    if let Err(error) = self.request.option(host, budget, heap, key, value)? {
                        return Ok(Step::error(error));
                    }
                }
                jillclimb_intl_option::Step::Invoke(call) => {
                    return Ok(Step::Invoke(
                        call.map_resume(|next| Resume(Next::Option(self, next))),
                    ));
                }
            }
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        budget.check(host)?;
        Ok(match self.request.finish(self.mode) {
            Ok(resolved) => Step::Ready(resolved),
            Err(error) => Step::error(error),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Request {
    locale: Locale,
    settings: Settings,
    hour12: Option<bool>,
}

impl Request {
    fn new(locale: Locale) -> Self {
        let settings = Settings {
            language: locale.language,
            calendar: locale.calendar.unwrap_or(Calendar::Gregory),
            hour_cycle: locale.hour_cycle.unwrap_or(match locale.language {
                Language::English
                | Language::Arabic
                | Language::EgyptianArabic
                | Language::Hindi
                | Language::Korean => HourCycle::H12,
                Language::German
                | Language::AustrianGerman
                | Language::French
                | Language::Japanese
                | Language::Chinese
                | Language::Italian => HourCycle::H23,
            }),
            numbering_system: locale.numbering_system.unwrap_or(
                if locale.language == Language::EgyptianArabic {
                    NumberingSystem::Arab
                } else {
                    NumberingSystem::Latn
                },
            ),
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
        if key == Key::LocaleMatcher {
            let matcher = jillclimb_locale_list::parse_matcher(host, budget, heap, Some(value))?;
            return Ok(matcher.map(|_| ()));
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
        if key == Key::NumberingSystem {
            let current = self.settings.numbering_system;
            let system = match jillclimb_locale_list::system_option(host, budget, current, units)? {
                Ok(system) => system,
                Err(error) => return Ok(Err(error)),
            };
            if system != current {
                self.settings.numbering_system = system;
                self.locale.numbering_system = None;
            }
            return Ok(Ok(()));
        }
        if key == Key::Calendar
            && !is_well_formed_type(units, || budget.charge(host, Resource::Fuel, 1))?
        {
            return Ok(Err(ErrorKind::Range));
        }
        if key == Key::TimeZone {
            let Some(zone) = TimeZone::parse(units) else {
                return Ok(Err(ErrorKind::Range));
            };
            self.settings.time_zone = zone;
            return Ok(Ok(()));
        }
        Ok(self.text(key, units).ok_or(ErrorKind::Range))
    }

    fn text(&mut self, key: Key, units: &[u16]) -> Option<()> {
        let fields = &mut self.settings.fields;
        match key {
            Key::Calendar => {
                // Unsupported, well-formed calendars do not override the locale.
                if let Some(calendar) = Calendar::parse(units)
                    && self.settings.calendar != calendar
                {
                    self.settings.calendar = calendar;
                    self.locale.calendar = None;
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
            Key::NumberingSystem
            | Key::TimeZone
            | Key::Hour12
            | Key::Fraction
            | Key::LocaleMatcher => return None,
        }
        Some(())
    }

    fn finish(mut self, mode: Mode) -> Result<Resolved, ErrorKind> {
        if let Some(hour12) = self.hour12 {
            self.settings.hour_cycle = match (hour12, self.locale.language) {
                (false, _) => HourCycle::H23,
                (true, Language::Japanese) => HourCycle::H11,
                (true, _) => HourCycle::H12,
            };
            self.locale.hour_cycle = None;
        }
        let options = Options::resolve(self.settings, mode).map_err(|_| ErrorKind::Type)?;
        Ok(Resolved {
            options,
            calendar: self.locale.calendar.is_some(),
            hour_cycle: self.locale.hour_cycle.is_some(),
            numbering_system: self.locale.numbering_system.is_some(),
        })
    }
}

/// Validate the complete locale request before reading any options.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    options: Value,
    mode: Mode,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let list = pin!(jillclimb_locale_request::begin(
        host,
        budget,
        heap,
        locales,
        Goal::Available(jillclimb_locale_list::Available::DateTime)
    ))
    .await?;
    pin!(selected(host, budget, heap, list, options, mode)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    // Both inner continuations admit the reply before we use the saved options.
    match resume.0 {
        Next::List(next, options, mode) => {
            let list = pin!(jillclimb_locale_request::resume(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(selected(host, budget, heap, list, options, mode)).await
        }
        Next::Option(reader, next) => {
            let step = pin!(jillclimb_intl_option::resume(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(reader.advance(host, budget, heap, Some(step))).await
        }
    }
}

async fn selected<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    list: jillclimb_locale_request::Step,
    options: Value,
    mode: Mode,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let locale = match list {
        jillclimb_locale_request::Step::Ready(None) => Locale::default(),
        jillclimb_locale_request::Step::Ready(Some(id)) => {
            // Extract only supported keywords. Discard the canonical spelling
            // before any option getter can enter guest code.
            let locale = pin!(jillclimb_locale_list::with_selected(
                host,
                budget,
                heap,
                Some(id),
                |budget, units| Locale::requested(host, budget, units)
            ))
            .await?;
            locale.ok_or(Fault::InvalidState)?
        }
        jillclimb_locale_request::Step::Invoke(step) => {
            return Ok(Step::Invoke(
                step.map_resume(|next| Resume(Next::List(next, options, mode))),
            ));
        }
    };
    let Some(source) = jillclimb_intl_option::Options::coerce(options) else {
        return Ok(Step::error(ErrorKind::Type));
    };
    let reader = Reader {
        request: Request::new(locale),
        source,
        mode,
        // Undefined options are equivalent to a fresh null-prototype object.
        index: if matches!(options, Value::Undefined) {
            KEYS.len()
        } else {
            0
        },
    };
    pin!(reader.advance(host, budget, heap, None)).await
}

/// Write a selected pattern into a host-provided guest string.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    time: impl Into<Moment>,
    options: Options,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut buffer = Buffer::new();
    let pattern = buffer
        .render(time, options)
        .map_err(|_| Fault::InvalidState)?;
    pin!(heap.reserve(host, budget, 1, pattern.units().len())).await?;
    heap.intern(host, budget, pattern.units())
}
