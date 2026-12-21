//! Ordered, validated arguments of an Intl.Locale constructor.
#![no_std]

use core::pin::pin;

use jillclimb_binary::to_uint32;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_canonical_tag::{Error, Overrides};
use jillclimb_coerce::{Text, to_boolean};
use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_intl_option::{Kind, Options, Resume, Step};
use jillclimb_language_tag::{Keyword, LanguageField, LanguageTag, Work, weekday_name};
use jillclimb_locale_list::Fuel;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{BigIntId, StringId, Value};

const ORDER: [Field; 11] = [
    Field::Base(LanguageField::Language),
    Field::Base(LanguageField::Script),
    Field::Base(LanguageField::Region),
    Field::Base(LanguageField::Variants),
    Field::Key(Keyword::Calendar),
    Field::Key(Keyword::Collation),
    Field::Key(Keyword::FirstDayOfWeek),
    Field::Key(Keyword::HourCycle),
    Field::Key(Keyword::CaseFirst),
    Field::Key(Keyword::Numeric),
    Field::Key(Keyword::NumberingSystem),
];

/// Stable across guest calls and relocation of every heap buffer.
/// Validation happens before the next option getter can run.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    tag: Saved,
    fields: [Property; ORDER.len()],
    options: Options,
}

impl Settings {
    /// The caller has already performed any observable `ToPrimitive` step.
    pub async fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
        options: Value,
    ) -> Result<Result<Self, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let absent = matches!(options, Value::Undefined);
        let Some(options) = Options::coerce(options) else {
            return Ok(Err(ErrorKind::Type));
        };
        let strings = heap.strings()?;
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(text) = Text::new(value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let units = text.units(strings)?;
        if pin!(LanguageTag::parse_with(units, &mut Fuel::new(host, budget)))
            .await?
            .is_none()
        {
            return Ok(Err(ErrorKind::Range));
        }
        Ok(Ok(Self {
            tag: Saved::retain(value)?,
            fields: [if absent {
                Property::Missing
            } else {
                Property::Unread
            }; ORDER.len()],
            options,
        }))
    }

    pub const fn start(&mut self) -> Cursor<'_> {
        Cursor {
            settings: self,
            pending: None,
        }
    }
}

/// The conversion and the retained receiver cannot be resumed separately.
#[derive(Clone, Copy, Debug)]
pub struct Pending {
    settings: Settings,
    resume: Resume,
}

impl Pending {
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.resume.check_heap(heap)
    }

    pub const fn resume(&mut self, value: Value) -> Cursor<'_> {
        Cursor {
            settings: &mut self.settings,
            pending: Some((self.resume, value)),
        }
    }
}

/// Borrow retained settings across polls to avoid copying every field
/// on the native stack. Each callback result may advance only one field.
pub struct Cursor<'a> {
    settings: &'a mut Settings,
    pending: Option<(Resume, Value)>,
}

impl<'a> Cursor<'a> {
    pub async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Action<'a>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let settings = self.settings;
        // Eleven fixed keys. After a guest call, skip the prefix whose
        // observable getters and conversions have already completed.
        let mut fields = settings.fields.iter_mut().zip(ORDER);
        loop {
            let Some((slot, field)) = fields.next() else {
                return Ok(Action::Render(Ready(settings)));
            };
            if !matches!(slot, Property::Unread) {
                continue;
            }
            let mut request = Request {
                options: &mut settings.options,
                slot,
                field,
            };
            let step = match self.pending.take() {
                Some((resume, value)) => {
                    pin!(jillclimb_intl_option::resume(
                        host,
                        budget,
                        heap,
                        resume,
                        Ok(value)
                    ))
                    .await?
                }
                None => pin!(request.read(host, budget, heap)).await?,
            };
            budget.charge_fuel(host, 1).await?;
            let mut supplied = match step {
                Step::Ready(supplied) => supplied,
                Step::Invoke(call) => return Ok(Action::Invoke(Interrupted { settings, call })),
            };
            if request.numeric()
                && let Some(value) = supplied
            {
                supplied = Some(Value::Boolean(to_boolean(heap, value)?));
            }
            let accepted = pin!(request.accept(host, budget, heap.strings()?, supplied)).await?;
            if let Err(error) = accepted {
                let call = CallStep::Complete(BuiltinStep::Error(error));
                return Ok(Action::Invoke(Interrupted { settings, call }));
            }
        }
    }
}

pub enum Action<'a> {
    Invoke(Interrupted<'a>),
    Render(Ready<'a>),
}

pub struct Interrupted<'a> {
    settings: &'a Settings,
    call: CallStep<Resume>,
}

impl Interrupted<'_> {
    pub fn map_resume<T>(self, wrap: impl FnOnce(Pending) -> T) -> CallStep<T>
    where
        T: Copy,
    {
        self.call.map_resume(|resume| {
            wrap(Pending {
                settings: *self.settings,
                resume,
            })
        })
    }
}

/// A single pending property. Accepting its value consumes the request.
struct Request<'a> {
    options: &'a mut Options,
    slot: &'a mut Property,
    field: Field,
}

impl Request<'_> {
    async fn read<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = self.field.name();
        // All option keys are fixed ASCII names in the specification.
        let mut units = [0; 16];
        let target = units.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
        for (unit, byte) in target.iter_mut().zip(name.bytes()) {
            *unit = u16::from(byte);
        }
        let kind = if self.numeric() {
            Kind::Raw
        } else {
            Kind::String
        };
        pin!(self.options.read(host, budget, heap, target, kind)).await
    }

    /// None denotes a missing property. An explicit primitive undefined
    /// returned by an object's conversion still goes through `ToString`.
    async fn accept<H>(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        value: Option<Value>,
    ) -> Result<Result<(), ErrorKind>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let field = self.field;
        if let Some(value) = value {
            let Some(text) = Text::new(value)? else {
                return Ok(Err(ErrorKind::Type));
            };
            let units = text.units(strings)?;
            let saved = if let Field::Key(Keyword::FirstDayOfWeek) = field
                && let Some(day) = weekday_name(units)
            {
                Saved::Day(day)
            } else {
                let mut parsed = Overrides::default();
                if !pin!(field.add(&mut parsed, units, &mut Fuel::new(host, budget))).await? {
                    return Ok(Err(ErrorKind::Range));
                }
                Saved::retain(value)?
            };
            *self.slot = Property::Supplied(saved);
        } else {
            *self.slot = Property::Missing;
        }
        Ok(Ok(()))
    }

    const fn numeric(&self) -> bool {
        matches!(self.field, Field::Key(Keyword::Numeric))
    }
}

/// Validated settings retained across both length and rendering passes.
pub struct Ready<'a>(&'a Settings);

impl Ready<'_> {
    pub async fn write<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        let mut tag_literal = [0; 8];
        let units = self.0.tag.units(strings, &mut tag_literal)?;
        let mut step = Fuel::new(host, budget);
        let tag = pin!(LanguageTag::parse_with(units, &mut step))
            .await?
            .ok_or(Fault::InvalidState)?;
        let mut inline = [[0u16; 8]; ORDER.len()];
        let mut options = Overrides::default();
        for ((field, saved), literal) in ORDER.into_iter().zip(&self.0.fields).zip(&mut inline) {
            if let Property::Supplied(value) = saved {
                let units = value.units(strings, literal)?;
                if !pin!(field.add(&mut options, units, &mut step)).await? {
                    return Err(Fault::InvalidState);
                }
            }
        }
        pin!(options.apply_with(tag, output, &mut step))
            .await
            .map_err(fault)
    }
}

/// A missing property has completed an observable read.
#[derive(Clone, Copy, Debug)]
enum Property {
    Unread,
    Missing,
    Supplied(Saved),
}

#[derive(Clone, Copy)]
enum Field {
    Base(LanguageField),
    Key(Keyword),
}

impl Field {
    const fn name(self) -> &'static str {
        match self {
            Self::Base(LanguageField::Language) => "language",
            Self::Base(LanguageField::Script) => "script",
            Self::Base(LanguageField::Region) => "region",
            Self::Base(LanguageField::Variants) => "variants",
            Self::Key(Keyword::Calendar) => "calendar",
            Self::Key(Keyword::Collation) => "collation",
            Self::Key(Keyword::FirstDayOfWeek) => "firstDayOfWeek",
            Self::Key(Keyword::HourCycle) => "hourCycle",
            Self::Key(Keyword::CaseFirst) => "caseFirst",
            Self::Key(Keyword::Numeric) => "numeric",
            Self::Key(Keyword::NumberingSystem) => "numberingSystem",
        }
    }

    async fn add<'a, E>(
        self,
        options: &mut Overrides<'a>,
        units: &'a [u16],
        step: &mut impl Work<Error = E>,
    ) -> Result<bool, E> {
        let is = |text: &str| units.iter().copied().eq(text.encode_utf16());
        match self {
            Self::Base(field) => pin!(options.language_with(field, units, step)).await,
            Self::Key(Keyword::HourCycle) if !["h11", "h12", "h23", "h24"].into_iter().any(is) => {
                Ok(false)
            }
            Self::Key(Keyword::CaseFirst) if !["upper", "lower", "false"].into_iter().any(is) => {
                Ok(false)
            }
            Self::Key(key) => pin!(options.keyword_with(key, units, step)).await,
        }
    }
}

// The eleven tagged option fields are read by value. Avoid padding each
// word while preserving its nominal type across a suspended getter.
#[derive(Clone, Copy, Debug)]
#[repr(C, packed)]
struct Compact<T: Copy>(T);

// Only String inputs can yield unbounded, syntactically valid values.
// A finite Number whose spelling passes this grammar is a nonnegative
// integer of at most eight digits. Retain it exactly, without interning
// temporary strings or putting guest-sized text in the continuation.
#[derive(Clone, Copy, Debug)]
enum Saved {
    String(Compact<StringId>),
    Integer(Compact<u32>),
    Boolean(bool),
    Day([u8; 3]),
    Null,
    Nan,
    Infinity,
}

impl Saved {
    fn retain<E>(value: Value) -> Result<Self, Fault<E>> {
        Ok(match value {
            Value::String(id) => Self::String(Compact(id)),
            Value::Boolean(b) => Self::Boolean(b),
            Value::Null => Self::Null,
            Value::Number(n) if n.is_nan() => Self::Nan,
            Value::Number(f64::INFINITY) => Self::Infinity,
            Value::Number(n) => {
                let integer = to_uint32(n);
                if n != 0.0 && f64::from(integer).to_bits() != n.to_bits() {
                    return Err(Fault::InvalidState);
                }
                Self::Integer(Compact(integer))
            }
            Value::BigInt(id) if id == BigIntId::ZERO => Self::Integer(Compact(0)),
            Value::BigInt(_) | Value::Symbol(_) | Value::Undefined | Value::Object(_) => {
                return Err(Fault::InvalidState);
            }
        })
    }

    fn units<'a, E>(
        self,
        strings: Strings<'a>,
        inline: &'a mut [u16; 8],
    ) -> Result<&'a [u16], Fault<E>> {
        let raw = match self {
            Self::String(id) => return strings.get(id.0).ok_or(Fault::InvalidState),
            Self::Day(day) => {
                let dest = inline.get_mut(..day.len()).ok_or(Fault::InvalidState)?;
                for (out, unit) in dest.iter_mut().zip(day) {
                    *out = u16::from(unit);
                }
                return Ok(dest);
            }
            Self::Integer(n) => Value::Number(f64::from(n.0)),
            Self::Boolean(b) => Value::Boolean(b),
            Self::Null => Value::Null,
            Self::Nan => Value::Number(f64::NAN),
            Self::Infinity => Value::Number(f64::INFINITY),
        };
        let text = Text::new(raw)?.ok_or(Fault::InvalidState)?;
        let units = text.units(strings)?;
        let dest = inline.get_mut(..units.len()).ok_or(Fault::InvalidState)?;
        for (out, &unit) in dest.iter_mut().zip(units) {
            *out = unit;
        }
        Ok(dest)
    }
}

pub fn fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(e) => e,
    }
}
