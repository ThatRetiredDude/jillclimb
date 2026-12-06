//! ECMA-402 locale priority lists and options for deterministic services.

#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::Get;
use array_like::{array_from_list, create_index, length_of, list_capacity};
use call::{BuiltinStep, ErrorKind};
use canonical_tag::{Error, canonicalize};
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind, index_units};
use language_tag::{Keyword, LanguageTag};
use number_locale::Locale;
use numbering_system::System;
use policy::{Budget, Fault, Host, Resource};
use to_object::to_object_in;
use value::{ObjectId, PropertyKey, StringId, Value};

pub use intl_available::Available;

/// Resolved data locale and any supported numbering system requested
/// through a Unicode extension. A caller may still override the digits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Number {
    pub locale: Locale,
    pub extension: Option<System>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Matcher {
    BestFit,
    Lookup,
}

/// Both matchers use prefix lookup. Successful filtering retains the
/// entire canonical request.
#[derive(Clone, Copy, Debug)]
pub enum Locales {
    Canonical,
    Supported(Available, Value),
}

#[derive(Clone, Copy)]
enum List<'a> {
    Empty,
    Single(StringId),
    Indexed { object: ObjectId, length: usize },
    Prepared(&'a [Value]),
}

impl List<'_> {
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
        if let Some(tag) = locale(heap, locales)? {
            return Ok(Ok(Self::Single(tag)));
        }
        let object = if let Value::Object(object) = locales {
            object
        } else if matches!(locales, Value::Null) {
            return Ok(Err(ErrorKind::Type));
        } else {
            // Strings were handled as singleton lists. Other primitive
            // wrappers can only inherit length and indexed data properties.
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut scratch = heap.batch();
            let wrapper =
                to_object_in(host, budget, &mut scratch, locales)?.ok_or(Fault::InvalidState)?;
            scratch.prototype(wrapper)?.ok_or(Fault::InvalidState)?
        };
        let Some(length) = pin!(length_of(host, budget, heap, object)).await? else {
            return Ok(Err(ErrorKind::Type));
        };
        let length = length.get();
        if length == 0 {
            return Ok(Ok(Self::Empty));
        }
        Ok(Ok(Self::Indexed { object, length }))
    }

    const fn len(self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Single(_) => 1,
            Self::Indexed { length, .. } => length,
            Self::Prepared(tags) => tags.len(),
        }
    }

    fn at<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        index: usize,
    ) -> Result<Result<Option<Text>, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = match self {
            Self::Empty => return Err(Fault::InvalidState),
            Self::Single(tag) => return Ok(Ok(Text::new(Value::String(tag))?)),
            Self::Indexed { object, .. } => object,
            Self::Prepared(tags) => {
                let value = *tags.get(index).ok_or(Fault::Capacity)?;
                heap.check_value(value)?;
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                return Ok(Ok(Some(text)));
            }
        };
        let mut digits = [0; 20];
        let text = index_units(index, &mut digits).ok_or(Fault::Overflow)?;
        let Some(entry) = access::lookup_named(host, budget, heap, object, text)? else {
            return Ok(Ok(None));
        };
        let element = data(entry)?;
        if let Some(tag) = locale(heap, element)? {
            return Ok(Ok(Text::new(Value::String(tag))?));
        }
        // TODO(anp) resume object-valued locale coercion in a guest frame.
        if matches!(element, Value::Object(_)) {
            return Err(Fault::Unsupported);
        }
        Ok(Err(ErrorKind::Type))
    }

    /// Validate in property order before reading options or publishing
    /// output. Data descriptors have no side effects and can be revisited.
    fn measure<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        goal: Goal,
    ) -> Result<Result<Size, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut size = Size::default();
        for index in 0..self.len() {
            let source = match self.at(host, budget, heap, index)? {
                Ok(Some(tag)) => tag,
                Ok(None) => continue,
                Err(error) => return Ok(Err(error)),
            };
            let text = source.units(heap.strings()?)?;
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
                size.slots = size.slots.checked_add(1).ok_or(Fault::Overflow)?;
                size.units = size.units.checked_add(length).ok_or(Fault::Overflow)?;
            } else {
                size.slots = 1;
                size.units = size.units.max(length);
            }
        }
        if goal == Goal::Array {
            let (slots, units) = list_capacity(size.slots).ok_or(Fault::Overflow)?;
            size.slots = size.slots.checked_add(slots).ok_or(Fault::Overflow)?;
            size.units = size.units.checked_add(units).ok_or(Fault::Overflow)?;
        }
        Ok(Ok(size))
    }

    fn collect<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        available: Option<Available>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let object = array_from_list(host, budget, &mut batch, &[])?;
        let mut count = 0u32;
        for index in 0..self.len() {
            let Some(id) = self.canonical(host, budget, &mut batch, index, available)? else {
                continue;
            };
            let value = Value::String(id);
            let mut present = false;
            for prior in 0..count {
                let key = batch
                    .find_index(host, budget, prior)?
                    .ok_or(Fault::InvalidState)?;
                if access::get(host, budget, &batch, object, PropertyKey::String(key))?
                    == Get::Value(value)
                {
                    present = true;
                    break;
                }
            }
            if present {
                continue;
            }
            create_index(host, budget, &mut batch, object, count, value)?;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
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
        available: Option<Available>,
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
        let size = write_tag(host, budget, source.units(heap.strings()?)?, None)?;
        // A filtered spelling must not occupy guest storage.
        let mut batch = heap.batch();
        let id = batch.create_string(host, budget, size, |strings, units, budget| {
            let input = source.units(strings)?;
            let used = write_tag(host, budget, input, Some(units))?;
            if used != size {
                return Err(Fault::InvalidState);
            }
            Ok(used)
        })?;
        if let Some(service) = available
            && !service.matches(batch.string(id)?)
        {
            return Ok(None);
        }
        budget.check(host)?;
        batch.commit();
        Ok(Some(id))
    }

    fn find<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        goal: Goal,
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let available = (goal == Goal::FirstEnglish).then_some(Available::English);
        for index in 0..self.len() {
            if let Some(tag) = self.canonical(host, budget, heap, index, available)? {
                return Ok(Some(tag));
            }
        }
        Ok(None)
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
    let list = match pin!(List::open(host, budget, heap, locales)).await? {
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

/// Inspect the first matching request without retaining its canonical string.
/// The borrowed spelling and its temporary heap ID cannot escape.
pub async fn with_english<H, T>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    inspect: impl FnOnce(&mut Budget, Option<&[u16]>) -> Result<T, Fault<H::Error>>,
) -> Result<Result<T, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let goal = Goal::FirstEnglish;
    let list = match pin!(prepare(host, budget, heap, locales, goal)).await? {
        Ok(list) => list,
        Err(error) => return Ok(Err(error)),
    };
    let mut scratch = heap.batch();
    let tag = match list.find(host, budget, &mut scratch, goal)? {
        Some(id) => Some(scratch.string(id)?),
        None => None,
    };
    let result = inspect(budget, tag)?;
    budget.check(host)?;
    Ok(Ok(result))
}

/// Inspect an already selected request in canonical form. The temporary
/// string cannot escape the batch, even if its inspection fails.
pub async fn with_selected<H, T>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selected: Option<StringId>,
    inspect: impl FnOnce(&mut Budget, &[u16]) -> Result<T, Fault<H::Error>>,
) -> Result<Option<T>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Some(id) = selected else { return Ok(None) };
    let len = write_tag(host, budget, heap.string(id)?, None)?;
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let mut scratch = heap.batch();
    let tag = List::Single(id)
        .canonical(host, budget, &mut scratch, 0, None)?
        .ok_or(Fault::InvalidState)?;
    let result = inspect(budget, scratch.string(tag)?)?;
    budget.check(host)?;
    Ok(Some(result))
}

/// Resolve a request selected with `Available::Number`. No temporary
/// heap reference to the canonical spelling escapes the inspection.
pub fn number<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selected: Option<StringId>,
) -> impl Future<Output = Result<Option<Number>, Fault<H::Error>>>
where
    H: HeapHost,
{
    with_selected(host, budget, heap, selected, move |budget, tag| {
        let locale = intl_available::lookup(tag, Locale::lookup).ok_or(Fault::InvalidState)?;
        let extension = system_keyword(host, budget, tag)?;
        Ok(Number { locale, extension })
    })
}

/// Extract a supported Unicode numbering system from the original spelling
/// of an already validated request. Release temporary canonical text.
pub async fn numbering_system<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selected: Option<StringId>,
) -> Result<Option<System>, Fault<H::Error>>
where
    H: HeapHost,
{
    let system = pin!(with_selected(
        host,
        budget,
        heap,
        selected,
        |budget, tag| {
            if Available::English.matches(tag) {
                system_keyword(host, budget, tag)
            } else {
                Ok(None)
            }
        }
    ))
    .await?;
    Ok(system.flatten())
}

/// Read the numbering system from an already canonicalized tag.
pub fn system_keyword<H>(
    host: &H,
    budget: &mut Budget,
    units: &[u16],
) -> Result<Option<System>, Fault<H::Error>>
where
    H: Host,
{
    let mut step = || budget.charge(host, Resource::Fuel, 1);
    let tag = LanguageTag::parse(units, &mut step)?.ok_or(Fault::InvalidState)?;
    Ok(tag
        .keyword(Keyword::NumberingSystem, step)?
        .and_then(System::parse))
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
    let prepared = pin!(prepare(host, budget, heap, locales, goal)).await?;
    match prepared {
        Ok(list) => Ok(Ok(list.find(host, budget, heap, goal)?)),
        Err(error) => Ok(Err(error)),
    }
}

async fn prepare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    goal: Goal,
) -> Result<Result<List<'static>, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = match pin!(List::open(host, budget, heap, locales)).await? {
        Ok(list) => list,
        Err(error) => return Ok(Err(error)),
    };
    let size = match list.measure(host, budget, heap, goal)? {
        Ok(size) => size,
        Err(error) => return Ok(Err(error)),
    };
    if size.slots == 0 {
        return Ok(Ok(List::Empty));
    }
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    Ok(Ok(list))
}

/// Build an ordered array from the already observed, validated primitive
/// spellings retained by the VM. The original array-like object is never read again.
pub async fn collected<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tags: &[Value],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = List::Prepared(tags);
    let size = list
        .measure(host, budget, heap, Goal::Array)?
        .map_err(|_| Fault::InvalidState)?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let result = list.collect(host, budget, heap, None)?;
    Ok(Value::Object(result))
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
    array(
        host,
        budget,
        heap,
        locales,
        Locales::Supported(Available::English, options),
    )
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
    let list = match pin!(List::open(host, budget, heap, locales)).await? {
        Ok(list) => list,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    let size = match list.measure(host, budget, heap, Goal::Array)? {
        Ok(size) => size,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    if let Locales::Supported(_, options) = kind
        && !matches!(options, Value::Undefined)
    {
        let Some(entry) = pin!(access::named_v(
            host,
            budget,
            heap,
            options,
            &b"localeMatcher".map(u16::from),
        ))
        .await?
        else {
            return Ok(BuiltinStep::Error(ErrorKind::Type));
        };
        let value = data(entry)?;
        let supplied = (!matches!(value, Value::Undefined)).then_some(value);
        if let Err(error) = parse_matcher(host, budget, heap, supplied)? {
            return Ok(BuiltinStep::Error(error));
        }
    }
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let available = match kind {
        Locales::Canonical => None,
        Locales::Supported(service, _) => Some(service),
    };
    let result = list.collect(host, budget, heap, available)?;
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
    let supplied = (!matches!(value, Value::Undefined)).then_some(value);
    parse_matcher(host, budget, heap, supplied)
}

/// Validate a primitive after any observable conversion. Only a missing
/// option uses the default. Even a conversion returning undefined must
/// convert to text and match one of the allowed spellings.
pub fn parse_matcher<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Option<Value>,
) -> Result<Result<Matcher, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Some(value) = value else {
        return Ok(Ok(Matcher::BestFit));
    };
    budget.charge(host, Resource::Fuel, 1)?;
    // A decimal integer cannot spell either matcher.
    if matches!(value, Value::BigInt(_)) {
        return Ok(Err(ErrorKind::Range));
    }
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

/// Read an Intl option by its UTF-16 name, including inherited and
/// virtual data properties. Missing keys consume no string storage.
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
    data(access::named(host, budget, heap, object, name)?)
}

const fn data<E>(entry: Get) -> Result<Value, Fault<E>> {
    match entry {
        Get::Value(value) => Ok(value),
        // TODO(anp) resume the operation after invoking the getter in a guest frame.
        Get::Getter(_) => Err(Fault::Unsupported),
    }
}

/// Read a single locale request without invoking guest object conversion.
pub fn locale<H>(heap: &Heap<H>, value: Value) -> Result<Option<StringId>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::String(tag) = value {
        return Ok(Some(tag));
    }
    if let Value::Object(id) = value
        && let ObjectKind::Locale(tag) = heap.kind(id)?
    {
        return Ok(Some(tag));
    }
    Ok(None)
}

/// Validate the entire request, then obtain its canonical primary language.
/// Invalid spellings return `None`. No temporary tag enters the heap.
pub fn language<H>(
    host: &H,
    budget: &mut Budget,
    spelling: &[u16],
) -> Result<Option<[u8; 8]>, Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    let mut step = || budget.charge(host, Resource::Fuel, 1);
    let Some(tag) = LanguageTag::parse(spelling, &mut step)? else {
        return Ok(None);
    };
    let language = canonical_tag::language(tag, step).map_err(canonical_fault)?;
    Ok(Some(language))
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

/// Preserve terminal faults when measuring or writing locale data.
pub fn canonical_fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(error) => error,
    }
}
