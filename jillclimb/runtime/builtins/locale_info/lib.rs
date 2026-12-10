//! ECMA-402 Locale accessors and information methods. Every record,
//! array and extracted string is created in one unpublished heap batch.
#![no_std]

use core::iter::once;
use core::pin::pin;

use jillclimb_array_like::{array_from_list, create_index, list_capacity};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intl_record::{Data, Size, record, strings};
use jillclimb_intrinsic::LocaleMethod;
use jillclimb_language_tag::{Keyword, LanguageTag};
use jillclimb_locale_data::Week;
use jillclimb_locale_options::fault;
use jillclimb_number_locale::Locale;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{StringId, Value};

/// No borrowed guest slices escape preflight. A requested tag field is
/// read again after reservation, which may move all heap buffers.
enum Answer {
    Value(Value),
    Field {
        field: Field,
        length: usize,
        list: bool,
    },
    Names(&'static [&'static str]),
    NumberingSystem(&'static str),
    Direction(Option<&'static str>),
    Week(Week),
}

impl Answer {
    fn select<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: StringId,
        method: LocaleMethod,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let raw = heap.string(id)?;
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let tag = LanguageTag::parse(raw, &mut step)?.ok_or(Fault::InvalidState)?;
        let field = match method {
            LocaleMethod::Constructor
            | LocaleMethod::Maximize
            | LocaleMethod::Minimize
            | LocaleMethod::ToString => return Err(Fault::InvalidState),
            LocaleMethod::GetTextInfo => {
                return Ok(Self::Direction(
                    jillclimb_locale_data::direction(tag, step).map_err(fault)?,
                ));
            }
            LocaleMethod::GetWeekInfo => {
                return Ok(Self::Week(Week::of(tag, step).map_err(fault)?));
            }
            LocaleMethod::GetTimeZones => {
                return Ok(match tag.region() {
                    Some(region) => Self::Names(jillclimb_time_zone::region_names(region)),
                    None => Self::Value(Value::Undefined),
                });
            }
            LocaleMethod::BaseName => Field::BaseName,
            LocaleMethod::Language => Field::Language,
            LocaleMethod::Region => Field::Region,
            LocaleMethod::Script => Field::Script,
            LocaleMethod::Variants => Field::Variants,
            LocaleMethod::CaseFirst => Field::Key(Keyword::CaseFirst),
            LocaleMethod::FirstDayOfWeek => Field::Key(Keyword::FirstDayOfWeek),
            LocaleMethod::Numeric => Field::Key(Keyword::Numeric),
            LocaleMethod::Calendar | LocaleMethod::GetCalendars => Field::Key(Keyword::Calendar),
            LocaleMethod::Collation | LocaleMethod::GetCollations => Field::Key(Keyword::Collation),
            LocaleMethod::HourCycle | LocaleMethod::GetHourCycles => Field::Key(Keyword::HourCycle),
            LocaleMethod::NumberingSystem | LocaleMethod::GetNumberingSystems => {
                Field::Key(Keyword::NumberingSystem)
            }
        };
        let units = field.get(raw, tag, &mut step)?;
        if method == LocaleMethod::Numeric {
            return Ok(Self::Value(Value::Boolean(matches!(units, Some([])))));
        }
        let list = matches!(
            method,
            LocaleMethod::GetCalendars
                | LocaleMethod::GetCollations
                | LocaleMethod::GetHourCycles
                | LocaleMethod::GetNumberingSystems
        );
        if let Some(units) = units {
            if !list && let Some(id) = heap.find(host, budget, units)? {
                return Ok(Self::Value(Value::String(id)));
            }
            return Ok(Self::Field {
                field,
                length: units.len(),
                list,
            });
        }
        if !list {
            return Ok(Self::Value(Value::Undefined));
        }
        if method == LocaleMethod::GetCalendars {
            return Ok(Self::Names(
                jillclimb_locale_data::calendars(tag, step).map_err(fault)?,
            ));
        }
        if method == LocaleMethod::GetHourCycles {
            return Ok(Self::Names(
                jillclimb_locale_data::hour_cycles(tag, step).map_err(fault)?,
            ));
        }
        if method == LocaleMethod::GetCollations {
            // Every installed Collator has an available primary language.
            let orders = match jillclimb_collator_style::Locale::parse(tag.language()) {
                Some(locale) => locale.collations(),
                None => &["emoji", "eor"],
            };
            return Ok(Self::Names(orders));
        }
        // NumberingSystemsOfLocale uses the first NumberFormat preference
        // for a prefix match. Unmatched requests always return Latin digits.
        let name = match jillclimb_intl_available::lookup(raw, Locale::lookup) {
            Some(locale) => locale.system(None).name(),
            None => "latn",
        };
        Ok(Self::NumberingSystem(name))
    }

    fn size<H>(&self, host: &H, budget: &mut Budget) -> Result<Size, Fault<H::Error>>
    where
        H: Host,
    {
        let mut size = Size::default();
        match *self {
            Self::Value(_) => {}
            Self::Names(names) => return Size::strings(host, budget, names.iter().copied()),
            Self::NumberingSystem(name) => return Size::strings(host, budget, once(name)),
            Self::Field { list, length, .. } => {
                let (slots, units) = if list {
                    list_capacity(1).ok_or(Fault::Overflow)?
                } else {
                    (0, 0)
                };
                size.slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                size.units = units.checked_add(length).ok_or(Fault::Overflow)?;
            }
            Self::Direction(dir) => size.record(direction_fields(dir))?,
            Self::Week(week) => {
                (size.slots, size.units) =
                    list_capacity(week.weekend().len()).ok_or(Fault::Overflow)?;
                size.record(week_fields(week, Value::Undefined))?;
            }
        }
        Ok(size)
    }

    fn build<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: StringId,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match *self {
            Self::Value(v) => Ok(v),
            Self::Names(names) => strings(host, budget, heap, names.iter().copied()),
            Self::NumberingSystem(name) => strings(host, budget, heap, once(name)),
            Self::Direction(dir) => record(host, budget, heap, direction_fields(dir)),
            Self::Week(week) => {
                let list = array_from_list(host, budget, heap, &[])?;
                for (index, &day) in week.weekend().iter().enumerate() {
                    budget.charge(host, Resource::Fuel, 1)?;
                    let index = u32::try_from(index).map_err(|_| Fault::Overflow)?;
                    create_index(
                        host,
                        budget,
                        heap,
                        list,
                        index,
                        Value::Number(f64::from(day)),
                    )?;
                }
                record(host, budget, heap, week_fields(week, Value::Object(list)))
            }
            Self::Field {
                field,
                length,
                list,
            } => {
                let id = heap.create_string(host, budget, length, |strings, dest, budget| {
                    let mut step = || budget.charge(host, Resource::Fuel, 1);
                    let raw = strings.get(id).ok_or(Fault::InvalidState)?;
                    let tag = LanguageTag::parse(raw, &mut step)?.ok_or(Fault::InvalidState)?;
                    let text = field.get(raw, tag, step)?.ok_or(Fault::InvalidState)?;
                    jillclimb_heap::copy(host, budget, text, dest)?;
                    Ok(text.len())
                })?;
                let value = Value::String(id);
                if list {
                    let list = array_from_list(host, budget, heap, &[value])?;
                    Ok(Value::Object(list))
                } else {
                    Ok(value)
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    BaseName,
    Language,
    Script,
    Region,
    Variants,
    Key(Keyword),
}

impl Field {
    fn get<'a, E>(
        self,
        text: &'a [u16],
        tag: LanguageTag<'a>,
        step: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Option<&'a [u16]>, Fault<E>> {
        Ok(match self {
            Self::BaseName => {
                let end = text
                    .len()
                    .checked_sub(tag.extensions().len())
                    .ok_or(Fault::InvalidState)?;
                let prefix = text.get(..end).ok_or(Fault::InvalidState)?;
                Some(prefix.strip_suffix(&[0x2d]).unwrap_or(prefix))
            }
            Self::Language => Some(tag.language()),
            Self::Script => tag.script(),
            Self::Region => tag.region(),
            Self::Variants => (!tag.variants().is_empty()).then_some(tag.variants()),
            Self::Key(key) => tag.keyword(key, step)?,
        })
    }
}

/// Read the original Locale's internal slots, bypassing guest overrides.
pub async fn read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tag: StringId,
    method: LocaleMethod,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let answer = Answer::select(host, budget, heap, tag, method)?;
    if let Answer::Value(value) = answer {
        return Ok(value);
    }
    let size = answer.size(host, budget)?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let mut batch = heap.batch();
    let result = answer.build(host, budget, &mut batch, tag)?;
    budget.check(host)?;
    batch.commit();
    Ok(result)
}

const fn direction_fields(dir: Option<&'static str>) -> [(&'static str, Data<'static>); 1] {
    let value = match dir {
        Some(word) => Data::String(word),
        None => Data::Value(Value::Undefined),
    };
    [("direction", value)]
}

fn week_fields(week: Week, weekend: Value) -> [(&'static str, Value); 2] {
    [
        ("firstDay", Value::Number(f64::from(week.first()))),
        ("weekend", weekend),
    ]
}
