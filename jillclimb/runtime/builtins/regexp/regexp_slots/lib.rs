//! Validation and atomic changes to the internal slots of regular expressions.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource, Stop};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp::{Error, Flags, Pattern};
use jillclimb_regexp_host::{PatternExtent, PatternHost, PatternSlot};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const SYNTAX_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Syntax);
const LAST_INDEX: &[u8; 9] = b"lastIndex";

/// Pattern text and validated flags. A parsed pattern borrows the scratch
/// records only, so the instance can release its string view before mutation.
#[derive(Clone, Copy)]
pub struct PatternSource<'a> {
    units: &'a [u16],
    flags: Flags,
}

impl<'a> PatternSource<'a> {
    pub fn new(units: &'a [u16], flags: &[u16]) -> Option<Self> {
        Some(Self {
            units,
            flags: Flags::parse(flags)?,
        })
    }

    /// Both slots belong to a previously initialized matcher. Invalid
    /// flags or pattern syntax in those slots are terminal state errors.
    pub fn original<H>(
        heap: &'a Heap<H>,
        source: StringId,
        flags: StringId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Self::new(heap.string(source)?, heap.string(flags)?).ok_or(Fault::InvalidState)
    }

    pub async fn reserve<'b, H>(
        &self,
        host: &H,
        budget: &'b mut Budget,
    ) -> Result<(H::PatternBuffer, Reservation<'b>), Fault<H::Error>>
    where
        H: PatternHost,
    {
        let count = PatternExtent::for_units(self.units.len())
            .map_err(Fault::widen)?
            .slots();
        budget.charge(host, Resource::Fuel, count)?;
        pin!(budget.storage(host, count, || host.regexp_pattern(count))).await
    }

    pub fn parse_original<'n, H>(
        self,
        host: &H,
        budget: &mut Budget,
        slots: &'n mut [PatternSlot],
    ) -> Result<Pattern<'n>, Fault<H::Error>>
    where
        H: Host,
    {
        self.parse(host, budget, slots)?.ok_or(Fault::InvalidState)
    }

    /// Only a syntax error returns `None`. All other failures are terminal.
    pub fn parse<'n, H>(
        self,
        host: &H,
        budget: &mut Budget,
        slots: &'n mut [PatternSlot],
    ) -> Result<Option<Pattern<'n>>, Fault<H::Error>>
    where
        H: Host,
    {
        Ok(self.check(host, budget, slots)?.ok())
    }

    fn check<'n, H>(
        self,
        host: &H,
        budget: &mut Budget,
        slots: &'n mut [PatternSlot],
    ) -> Result<Result<Pattern<'n>, Syntax>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        // The host supplied a new mutable view after reserve checked the
        // buffer. The pattern borrows this exact view for its whole lifetime.
        let extent = PatternExtent::for_units(self.units.len()).map_err(Fault::widen)?;
        let slots = extent.view(slots).map_err(Fault::widen)?;
        match jillclimb_regexp::parse(self.units, self.flags, slots, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        }) {
            Ok(pattern) => Ok(Ok(pattern)),
            Err(Error::Syntax) => Ok(Err(Syntax::Pattern)),
            Err(Error::InvalidBackreference) => Ok(Err(Syntax::Backreference)),
            Err(error) => Err(fault(error).widen()),
        }
    }
}

/// Only guest syntax failures may become a catchable exception.
enum Syntax {
    Pattern,
    Backreference,
}

/// A non-configurable, non-enumerable own data property. Its value may
/// be any guest value and the guest can make it non-writable.
pub struct LastIndex {
    pub key: PropertyKey,
    pub value: Value,
    pub writable: bool,
}

impl LastIndex {
    pub fn get<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: ObjectId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let key = PropertyKey::String(
            heap.find(host, budget, &LAST_INDEX.map(u16::from))?
                .ok_or(Fault::InvalidState)?,
        );
        let Some(Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data { value, writable },
        }) = heap.own(host, budget, id, key)?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            key,
            value,
            writable,
        })
    }

    pub fn length<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<usize>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(value) = jillclimb_coerce::to_number(host, budget, heap, self.value)? else {
            return Ok(None);
        };
        Ok(Some(Length::from_number(value).get()))
    }

    /// Strict assignment also fails on a read-only property with the same value.
    /// Refresh this record after any guest callback.
    pub fn set<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
        value: Value,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if !self.writable {
            return Ok(false);
        }
        heap.define(
            host,
            budget,
            id,
            self.key,
            jillclimb_property::Partial::value(value),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Target {
    Fresh { prototype: ObjectId, legacy: bool },
    Recompile(ObjectId),
}

impl Target {
    pub async fn initialize<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Option<Value>,
        flags: Option<Value>,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + PatternHost,
    {
        let Some(source) = Argument::new(source)? else {
            return Ok(TYPE_ERROR);
        };
        let Some(flags) = Argument::new(flags)? else {
            return Ok(TYPE_ERROR);
        };
        let syntax = if let Some(text) = PatternSource::new(source.units(heap)?, flags.units(heap)?)
        {
            let (mut storage, mut guard) = pin!(text.reserve(host, budget)).await?;
            text.check(host, &mut guard, storage.as_mut())?.err()
        } else {
            Some(Syntax::Pattern)
        };
        // Releasing the host's scratch storage can make cancellation visible.
        budget.check(host)?;
        match syntax {
            Some(Syntax::Pattern) => return Ok(SYNTAX_ERROR),
            Some(Syntax::Backreference) => {
                let issue = Diagnostic::Syntax("invalid backreference");
                let id = pin!(issue.create(host, budget, heap)).await?;
                return Ok(BuiltinStep::Throw(Value::Object(id)));
            }
            None => {}
        }
        let (slots, units) = self.capacity(heap, &source, &flags)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        self.commit(host, budget, heap, &source, &flags)
    }

    fn capacity<H>(
        self,
        heap: &Heap<H>,
        source: &Argument,
        flags: &Argument,
    ) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut slots: usize = 0;
        let mut units: usize = 0;
        if let Self::Fresh { .. } = self {
            // Object, lastIndex key and lastIndex property.
            slots = 3;
            units = LAST_INDEX.len();
        }
        for value in [source, flags] {
            if let Argument::Converted(text) = value
                && text.inline().is_none()
            {
                continue;
            }
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            units = units
                .checked_add(value.units(heap)?.len())
                .ok_or(Fault::Overflow)?;
        }
        Ok((slots, units))
    }

    fn commit<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: &Argument,
        flags: &Argument,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let source = source.intern(host, budget, &mut batch)?;
        let flags = flags.intern(host, budget, &mut batch)?;
        match self {
            Self::Fresh { prototype, legacy } => {
                let kind = ObjectKind::RegExp {
                    source,
                    flags,
                    legacy,
                };
                let id = batch.create_object(host, budget, kind, Some(prototype))?;
                let key =
                    PropertyKey::String(batch.intern(host, budget, &LAST_INDEX.map(u16::from))?);
                let descriptor = Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind: Kind::Data {
                        value: Value::Number(0.0),
                        writable: true,
                    },
                };
                if !batch.define(host, budget, id, key, descriptor.into())? {
                    return Err(Fault::InvalidState);
                }
                budget.check(host)?;
                batch.commit();
                Ok(BuiltinStep::Return(Value::Object(id)))
            }
            Self::Recompile(id) => {
                let ObjectKind::RegExp { legacy, .. } = batch.kind(id)? else {
                    return Err(Fault::InvalidState);
                };
                let kind = ObjectKind::RegExp {
                    source,
                    flags,
                    legacy,
                };
                let last = LastIndex::get(host, budget, &batch, id)?;
                if last.writable {
                    let reset = (id, last.key, Value::Number(0.0));
                    batch.commit_set_kind(host, budget, reset, id, kind)?;
                    Ok(BuiltinStep::Return(Value::Object(id)))
                } else {
                    // Annex B replaces the matcher before setting lastIndex,
                    // even if strict assignment to that property throws.
                    batch.commit_kind(host, budget, id, kind)?;
                    Ok(TYPE_ERROR)
                }
            }
        }
    }
}

/// Keep conversions private until syntax, storage and quota checks succeed.
enum Argument {
    Empty,
    Converted(Text),
}

impl Argument {
    fn new<E>(value: Option<Value>) -> Result<Option<Self>, Fault<E>> {
        let Some(value) = value else {
            return Ok(Some(Self::Empty));
        };
        Ok(Text::new(value)?.map(Self::Converted))
    }

    fn units<'a, H>(&'a self, heap: &'a Heap<H>) -> Result<&'a [u16], Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Empty => Ok(&[]),
            Self::Converted(text) => text.units(heap.strings()?),
        }
    }

    fn intern<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Empty => heap.intern(host, budget, &[]),
            Self::Converted(text) => text.intern(host, budget, heap),
        }
    }
}

/// ECMA-262 `RegExpCreate` for literal operands. Use the realm's intrinsic
/// prototype regardless of any replacement of the global constructor.
pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: StringId,
    flags: StringId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    budget.check(host)?;
    let prototype = heap.intrinsic(Intrinsic::RegExpPrototype)?;
    pin!(
        Target::Fresh {
            prototype,
            legacy: true
        }
        .initialize(
            host,
            budget,
            heap,
            Some(Value::String(source)),
            Some(Value::String(flags))
        )
    )
    .await
}

pub fn fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Work(fault) => fault,
        Error::Syntax | Error::InvalidBackreference | Error::InvalidState => Fault::InvalidState,
        Error::Capacity => Fault::Capacity,
        Error::Overflow => Fault::Overflow,
        Error::Unsupported => Fault::Unsupported,
    }
}
