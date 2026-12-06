//! ECMA-402 locale priority lists and options for deterministic services.

#![forbid(unsafe_code)]
#![no_std]

use access::Get;
use call::{BuiltinStep, ErrorKind};
use canonical_tag::{Error, canonicalize};
use coerce::{Text, to_number};
use heap::{Heap, HeapHost, ObjectKind, index_units};
use intrinsic::Intrinsic;
use language_tag::LanguageTag;
use length::Length;
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use to_object::to_object;
use value::{ObjectId, PropertyKey, StringId, Value};

// The largest array-like index, 2^53 - 2, has 16 decimal digits.
const INDEX_UNITS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Matcher {
    BestFit,
    Lookup,
}

/// All available services resolve to English. Both matchers use prefix
/// lookup. Successful filtering retains the entire canonical request.
#[derive(Clone, Copy, Debug)]
pub enum Locales {
    Canonical,
    Supported(Value),
}

#[derive(Clone, Copy)]
enum List {
    Empty,
    Single(StringId),
    Indexed { object: ObjectId, length: usize },
}

impl List {
    async fn open<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        locales: Value,
    ) -> Result<Result<Self, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if matches!(locales, Value::Undefined) {
            return Ok(Ok(Self::Empty));
        }
        if let Value::String(tag) = locales {
            return Ok(Ok(Self::Single(tag)));
        }
        let Some(object) = to_object(host, budget, heap, locales).await? else {
            return Ok(Err(ErrorKind::Type));
        };
        let value = get(host, budget, heap, object, "length").await?;
        let Some(number) = to_number(host, budget, heap, value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let length = Length::from_number(number).get();
        if length == 0 {
            return Ok(Ok(Self::Empty));
        }
        heap.reserve(host, budget, 1, INDEX_UNITS).await?;
        Ok(Ok(Self::Indexed { object, length }))
    }

    const fn len(self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Single(_) => 1,
            Self::Indexed { length, .. } => length,
        }
    }

    fn at<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        index: usize,
    ) -> Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = match self {
            Self::Empty => return Err(Fault::InvalidState),
            Self::Single(tag) => return Ok(Ok(Some(tag))),
            Self::Indexed { object, .. } => object,
        };
        // Reuse the same space for missing index names. Existing properties
        // already reference interned names. No guest code runs in this batch.
        let mut digits = [0; 20];
        let text = index_units(index, &mut digits).ok_or(Fault::Overflow)?;
        let mut scratch = heap.batch();
        let key = scratch.intern(host, budget, text)?;
        let Some(element) = lookup(host, budget, &scratch, object, key)? else {
            return Ok(Ok(None));
        };
        // TODO(anp) resume object-valued locale coercion in a guest frame.
        if matches!(element, Value::Object(_)) {
            return Err(Fault::Unsupported);
        }
        let Value::String(tag) = element else {
            return Ok(Err(ErrorKind::Type));
        };
        // A property value must survive rollback of the temporary name.
        drop(scratch);
        heap.string(tag)?;
        Ok(Ok(Some(tag)))
    }

    /// Validate in property order before reading options or publishing
    /// output. Data descriptors have no side effects and can be revisited.
    fn measure<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        goal: Goal,
    ) -> Result<Result<Size, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut size = Size::default();
        if goal == Goal::Array {
            size.slots = 1;
            if matches!(self, Self::Indexed { .. }) {
                // Reuse the index scratch after publishing each element.
                size.slots = 2;
                size.units = INDEX_UNITS;
            }
        }
        for index in 0..self.len() {
            let source = match self.at(host, budget, heap, index)? {
                Ok(Some(tag)) => tag,
                Ok(None) => continue,
                Err(error) => return Ok(Err(error)),
            };
            let text = heap.string(source)?;
            let Some(tag) = LanguageTag::parse(text, || budget.charge(host, Resource::Fuel, 1))?
            else {
                return Ok(Err(ErrorKind::Range));
            };
            if goal == Goal::Validate || (goal == Goal::First && size.slots != 0) {
                continue;
            }
            let length = canonicalize(tag, None, || budget.charge(host, Resource::Fuel, 1))
                .map_err(canonical_fault)?;
            if goal == Goal::Array {
                // Each retained locale needs a string, at most ten digits
                // for its uint32 index, and an own data property.
                size.slots = size.slots.checked_add(3).ok_or(Fault::Overflow)?;
                size.units = size
                    .units
                    .checked_add(length)
                    .and_then(|n| n.checked_add(10))
                    .ok_or(Fault::Overflow)?;
            } else {
                size.slots = 1;
                size.units = size.units.max(length);
            }
        }
        Ok(Ok(size))
    }

    fn collect<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        english: bool,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let prototype = batch.intrinsic(Intrinsic::ArrayPrototype)?;
        let object = batch.create_object(
            host,
            budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            Some(prototype),
        )?;
        let mut count = 0u32;
        for index in 0..self.len() {
            let Some(id) = self.canonical(host, budget, &mut batch, index, english)? else {
                continue;
            };
            let value = Value::String(id);
            let mut present = false;
            for prior in 0..count {
                let key = batch
                    .find_index(host, budget, prior)?
                    .ok_or(Fault::InvalidState)?;
                if lookup(host, budget, &batch, object, key)? == Some(value) {
                    present = true;
                    break;
                }
            }
            if present {
                continue;
            }
            let key = batch.intern_index(host, budget, count)?;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
            if !batch.define(
                host,
                budget,
                object,
                PropertyKey::String(key),
                Descriptor::data(value).into(),
            )? {
                return Err(Fault::InvalidState);
            }
        }
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }

    fn canonical<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        index: usize,
        english: bool,
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(source) = self
            .at(host, budget, heap, index)?
            .map_err(|_| Fault::InvalidState)?
        else {
            return Ok(None);
        };
        let size = write_tag(host, budget, heap.string(source)?, None)?;
        // A filtered spelling must not occupy guest storage.
        let mut batch = heap.batch();
        let id = batch.create_string(host, budget, size, |strings, units, budget| {
            let input = strings.get(source).ok_or(Fault::InvalidState)?;
            let used = write_tag(host, budget, input, Some(units))?;
            if used != size {
                return Err(Fault::InvalidState);
            }
            Ok(used)
        })?;
        if english && !matches!(batch.string(id)?, [0x65, 0x6e] | [0x65, 0x6e, 0x2d, ..]) {
            return Ok(None);
        }
        budget.check(host)?;
        batch.commit();
        Ok(Some(id))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Goal {
    Validate,
    First,
    FirstEnglish,
    Array,
}

#[derive(Default)]
struct Size {
    slots: usize,
    units: usize,
}

/// Validate requests for a single-locale service with no relevant keys.
pub async fn validate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
) -> Result<Result<(), ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = match List::open(host, budget, heap, locales).await? {
        Ok(list) => list,
        Err(error) => return Ok(Err(error)),
    };
    Ok(list
        .measure(host, budget, heap, Goal::Validate)?
        .map(|_| ()))
}

/// Canonicalize the first request after checking the complete locale list.
pub fn first<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
) -> impl Future<Output = Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>>
where
    H: HeapHost,
{
    select(host, budget, heap, locales, Goal::First)
}

/// Return the first canonical request that matches en, including extensions.
pub fn first_english<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
) -> impl Future<Output = Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>>
where
    H: HeapHost,
{
    select(host, budget, heap, locales, Goal::FirstEnglish)
}

async fn select<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    goal: Goal,
) -> Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = match List::open(host, budget, heap, locales).await? {
        Ok(list) => list,
        Err(error) => return Ok(Err(error)),
    };
    let size = match list.measure(host, budget, heap, goal)? {
        Ok(size) => size,
        Err(error) => return Ok(Err(error)),
    };
    if size.slots == 0 {
        return Ok(Ok(None));
    }
    heap.reserve(host, budget, size.slots, size.units).await?;
    for index in 0..list.len() {
        if let Some(tag) = list.canonical(host, budget, heap, index, goal == Goal::FirstEnglish)? {
            return Ok(Ok(Some(tag)));
        }
    }
    Ok(Ok(None))
}

/// Filter an ordered, canonical list against the service's available locales.
pub fn supported<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    options: Value,
) -> impl Future<Output = Result<BuiltinStep, Fault<H::Error>>>
where
    H: HeapHost,
{
    array(host, budget, heap, locales, Locales::Supported(options))
}

/// Create a fresh array in request order, removing canonical duplicates.
pub async fn array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    kind: Locales,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = match List::open(host, budget, heap, locales).await? {
        Ok(list) => list,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    let size = match list.measure(host, budget, heap, Goal::Array)? {
        Ok(size) => size,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    if let Locales::Supported(options) = kind
        && !matches!(options, Value::Undefined)
    {
        let Some(object) = to_object(host, budget, heap, options).await? else {
            return Ok(BuiltinStep::Error(ErrorKind::Type));
        };
        if let Err(error) = matcher(host, budget, heap, object)? {
            return Ok(BuiltinStep::Error(error));
        }
    }
    heap.reserve(host, budget, size.slots, size.units).await?;
    let result = list.collect(host, budget, heap, matches!(kind, Locales::Supported(_)))?;
    Ok(BuiltinStep::Return(Value::Object(result)))
}

/// Read the case-sensitive locale matcher, defaulting to best fit.
pub fn matcher<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    options: ObjectId,
) -> Result<Result<Matcher, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let value = get_option(
        host,
        budget,
        heap,
        options,
        &b"localeMatcher".map(u16::from),
    )?;
    if matches!(value, Value::Undefined) {
        return Ok(Ok(Matcher::BestFit));
    }
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(text) = Text::new(value)? else {
        return Ok(Err(ErrorKind::Type));
    };
    let units = text.units(heap.strings()?)?;
    if units == b"lookup".map(u16::from) {
        Ok(Ok(Matcher::Lookup))
    } else if units == b"best fit".map(u16::from) {
        Ok(Ok(Matcher::BestFit))
    } else {
        Ok(Err(ErrorKind::Range))
    }
}

/// Look up an ordinary Intl option by its UTF-16 name. Ordinary
/// properties already have interned names. Use `get` for virtual
/// properties such as an array's length and a string wrapper's indices.
pub fn get_option<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    name: &[u16],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(Value::Object(object))?;
    let Some(key) = heap.find(host, budget, name)? else {
        return Ok(Value::Undefined);
    };
    Ok(lookup(host, budget, heap, object, key)?.unwrap_or(Value::Undefined))
}

/// Read a named property, including a virtual property with no interned name.
pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    name: &'static str,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.reserve(host, budget, 1, name.len()).await?;
    let mut scratch = heap.batch();
    let key = scratch.intern_str(host, budget, name)?;
    let value = lookup(host, budget, &scratch, object, key)?.unwrap_or(Value::Undefined);
    drop(scratch);
    heap.check_value(value)?;
    Ok(value)
}

fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    key: StringId,
) -> Result<Option<Value>, Fault<H::Error>>
where
    H: HeapHost,
{
    match access::lookup(host, budget, heap, object, PropertyKey::String(key))? {
        None => Ok(None),
        Some(Get::Value(value)) => Ok(Some(value)),
        // TODO(anp) resume the operation after invoking the getter in a guest frame.
        Some(Get::Getter(_)) => Err(Fault::Unsupported),
    }
}

fn write_tag<H>(
    host: &H,
    budget: &mut Budget,
    input: &[u16],
    output: Option<&mut [u16]>,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut step = || budget.charge(host, Resource::Fuel, 1);
    let tag = LanguageTag::parse(input, &mut step)?.ok_or(Fault::InvalidState)?;
    canonicalize(tag, output, step).map_err(canonical_fault)
}

fn canonical_fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(error) => error,
    }
}
