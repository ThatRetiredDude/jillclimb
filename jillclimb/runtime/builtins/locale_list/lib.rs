//! ECMA-402 locale priority lists and options for deterministic services.

#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_array_like::{ArrayIndex, array_from_list, create_index, length_of, list_capacity};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_canonical_tag::{Error, canonicalize_with};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Render, Strings, index_units};
use jillclimb_language_tag::{Keyword, LanguageTag, Work};
use jillclimb_number_locale::Locale;
use jillclimb_numbering_system::System;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

pub use jillclimb_intl_available::Available;

/// A subtag can be processed synchronously, but the number of subtags
/// and the comparisons used to order them are guest-controlled.
pub struct Fuel<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<'a, H> Fuel<'a, H> {
    pub const fn new(host: &'a H, budget: &'a mut Budget) -> Self {
        Self { host, budget }
    }
}

impl<H> Work for Fuel<'_, H>
where
    H: Host,
{
    type Error = Fault<H::Error>;

    fn tick(&mut self) -> Result<(), Self::Error> {
        self.budget.charge(self.host, Resource::Fuel, 1)
    }

    async fn step(&mut self) -> Result<(), Self::Error> {
        self.budget.charge_fuel(self.host, 1).await
    }
}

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
        let Some(length) = length_of(host, budget, heap, object)? else {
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

    async fn at<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        index: usize,
    ) -> Result<Result<Option<Text>, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge_fuel(host, 1).await?;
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
        let Some(entry) = jillclimb_access::lookup_named(host, budget, heap, object, text)? else {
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
    async fn measure<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Result<Size, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut size = Size::default();
        for index in 0..self.len() {
            let source = match pin!(self.at(host, budget, heap, index)).await? {
                Ok(Some(tag)) => tag,
                Ok(None) => continue,
                Err(error) => return Ok(Err(error)),
            };
            let text = source.units(heap.strings()?)?;
            let mut fuel = Fuel::new(host, budget);
            let Some(tag) = pin!(LanguageTag::parse_with(text, &mut fuel)).await? else {
                return Ok(Err(ErrorKind::Range));
            };
            let length = pin!(canonicalize_with(tag, None, &mut fuel))
                .await
                .map_err(canonical_fault)?;
            size.slots = size.slots.checked_add(1).ok_or(Fault::Overflow)?;
            size.units = size.units.checked_add(length).ok_or(Fault::Overflow)?;
        }
        let (slots, units) = list_capacity(size.slots).ok_or(Fault::Overflow)?;
        size.slots = size.slots.checked_add(slots).ok_or(Fault::Overflow)?;
        size.units = size.units.checked_add(units).ok_or(Fault::Overflow)?;
        Ok(Ok(size))
    }

    async fn collect<H>(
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
            let Some(id) = pin!(self.canonical(host, budget, &mut batch, index, available)).await?
            else {
                continue;
            };
            let value = Value::String(id);
            let mut present = false;
            for prior in 0..count {
                // Each lookup charges its own work. Settle it before the
                // next pair, keeping the unpublished array across refills.
                budget.enter(host).await?;
                let key = batch
                    .find_index(host, budget, prior)?
                    .ok_or(Fault::InvalidState)?;
                if jillclimb_access::get(host, budget, &batch, object, PropertyKey::String(key))?
                    == Get::Value(value)
                {
                    present = true;
                    break;
                }
            }
            if present {
                continue;
            }
            let index = ArrayIndex::new(count).ok_or(Fault::Overflow)?;
            create_index(host, budget, &mut batch, object, index, value)?;
            count = index.required_length();
        }
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }

    async fn canonical<H>(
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
        let Some(source) = pin!(self.at(host, budget, heap, index))
            .await?
            .map_err(|_| Fault::InvalidState)?
        else {
            return Ok(None);
        };
        let size = pin!(write_tag(
            host,
            budget,
            source.units(heap.strings()?)?,
            None
        ))
        .await?;
        // A filtered spelling must not occupy guest storage.
        let mut batch = heap.batch();
        let id = pin!(batch.create_string_async(host, budget, size, Canonical(source))).await?;
        if let Some(service) = available
            && !service.matches(batch.string(id)?)
        {
            return Ok(None);
        }
        budget.check(host)?;
        batch.commit();
        Ok(Some(id))
    }
}

#[derive(Default)]
struct Size {
    slots: usize,
    units: usize,
}

struct Canonical(Text);

impl<H> Render<H> for Canonical
where
    H: HeapHost,
{
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        pin!(write_tag(host, budget, self.0.units(strings)?, output)).await
    }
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
    let len = pin!(write_tag(host, budget, heap.string(id)?, None)).await?;
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let mut scratch = heap.batch();
    let tag = pin!(List::Single(id).canonical(host, budget, &mut scratch, 0, None))
        .await?
        .ok_or(Fault::InvalidState)?;
    let result = inspect(budget, scratch.string(tag)?)?;
    budget.check(host)?;
    Ok(Some(result))
}

/// Apply an already converted `numberingSystem` option during
/// `ResolveLocale`. An unsupported but well-formed type preserves the
/// selected system. Only a changed system supersedes a locale extension.
pub fn system_option<H>(
    host: &H,
    budget: &mut Budget,
    current: System,
    name: &[u16],
) -> Result<Result<System, ErrorKind>, Fault<H::Error>>
where
    H: Host,
{
    if !jillclimb_language_tag::is_well_formed_type(name, || {
        budget.charge(host, Resource::Fuel, 1)
    })? {
        return Ok(Err(ErrorKind::Range));
    }
    Ok(Ok(System::parse(name).unwrap_or(current)))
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
        let locale =
            jillclimb_intl_available::lookup(tag, Locale::lookup).ok_or(Fault::InvalidState)?;
        let extension = system_keyword(host, budget, tag)?;
        Ok(Number { locale, extension })
    })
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
    let size = pin!(list.measure(host, budget, heap))
        .await?
        .map_err(|_| Fault::InvalidState)?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let result = pin!(list.collect(host, budget, heap, None)).await?;
    Ok(Value::Object(result))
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
    let size = match pin!(list.measure(host, budget, heap)).await? {
        Ok(size) => size,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    if let Locales::Supported(_, options) = kind
        && !matches!(options, Value::Undefined)
    {
        let Some(entry) = pin!(jillclimb_access::named_v(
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
    let result = pin!(list.collect(host, budget, heap, available)).await?;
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
    data(jillclimb_access::named(host, budget, heap, object, name)?)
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
pub async fn language<H>(
    host: &H,
    budget: &mut Budget,
    spelling: &[u16],
) -> Result<Option<[u8; 8]>, Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    let mut step = Fuel::new(host, budget);
    let Some(tag) = pin!(LanguageTag::parse_with(spelling, &mut step)).await? else {
        return Ok(None);
    };
    let language = pin!(jillclimb_canonical_tag::language_with(tag, &mut step))
        .await
        .map_err(canonical_fault)?;
    Ok(Some(language))
}

async fn write_tag<H>(
    host: &H,
    budget: &mut Budget,
    input: &[u16],
    output: Option<&mut [u16]>,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut step = Fuel::new(host, budget);
    let tag = pin!(LanguageTag::parse_with(input, &mut step))
        .await?
        .ok_or(Fault::InvalidState)?;
    pin!(canonicalize_with(tag, output, &mut step))
        .await
        .map_err(canonical_fault)
}

/// Preserve terminal faults when measuring or writing locale data.
pub fn canonical_fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(error) => error,
    }
}
