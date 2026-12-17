//! Validation and atomic changes to the internal slots of regular expressions.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Reservation, Resource, Stop};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp::{Error, Flags, Pattern, Syntax, Work};
use jillclimb_regexp_host::{PatternAccess, PatternBuffer, PatternExtent, PatternSlot, fault};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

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
    ) -> Result<(Prepared<'a>, PatternBuffer<H>, Reservation<'b>), Fault<H::PatternError>>
    where
        H: PatternAccess,
    {
        let prepared = match pin!(self.prepare(host, budget)).await {
            Ok(prepared) => prepared,
            Err(error) => return Err(error.widen()),
        };
        match pin!(prepared.extent.reserve(host, budget)).await {
            Ok((slots, guard)) => Ok((prepared, slots, guard)),
            Err(error) => Err(error),
        }
    }

    async fn prepare(
        self,
        host: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<Prepared<'a>, Fault<Infallible>> {
        // Prepay for the full spelling, including the sizing scan.
        let work = PatternExtent::for_units(self.units.len())?;
        budget.fuel(host, work.slots()).await.map_err(Stop::fault)?;
        let extent = PatternExtent::for_pattern(self.units, self.flags, || budget.poll(host))?;
        Ok(Prepared {
            source: self,
            extent,
        })
    }
}

/// Keep the measured extent with the same borrowed source across suspension.
pub struct Prepared<'a> {
    source: PatternSource<'a>,
    extent: PatternExtent,
}

impl Prepared<'_> {
    pub async fn parse_original<'n, H>(
        self,
        host: &H,
        budget: &mut Budget,
        slots: &'n mut [PatternSlot],
    ) -> Result<Pattern<'n>, Fault<Infallible>>
    where
        H: Cancellation,
    {
        pin!(self.parse(host, budget, slots))
            .await?
            .ok_or(Fault::InvalidState)
    }

    /// Only a syntax error returns `None`. All other failures are terminal.
    pub async fn parse<'n, H>(
        self,
        host: &H,
        budget: &mut Budget,
        slots: &'n mut [PatternSlot],
    ) -> Result<Option<Pattern<'n>>, Fault<Infallible>>
    where
        H: Cancellation,
    {
        Ok(pin!(self.check(host, budget, slots)).await?.ok())
    }

    async fn check<'n, H>(
        self,
        host: &H,
        budget: &mut Budget,
        slots: &'n mut [PatternSlot],
    ) -> Result<Result<Pattern<'n>, Syntax>, Fault<Infallible>>
    where
        H: Cancellation,
    {
        budget.poll(host).map_err(Stop::fault)?;
        // The host supplied a new mutable view after reserve checked the
        // buffer. The pattern borrows this exact view for its whole lifetime.
        let slots = self.extent.view(slots)?;
        let work = Fuel { host, budget };
        match pin!(jillclimb_regexp::parse_runtime(
            self.source.units,
            self.source.flags,
            slots,
            work
        ))
        .await
        {
            Ok(pattern) => Ok(Ok(pattern)),
            Err(Error::Syntax(cause)) => Ok(Err(cause)),
            Err(error) => Err(fault(error)),
        }
    }
}

struct Fuel<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<H: Cancellation> Work for Fuel<'_, H> {
    type Error = Fault<Infallible>;

    fn tick(&mut self) -> Result<(), Fault<Infallible>> {
        self.budget
            .spend(self.host, Resource::Fuel, 1)
            .map_err(Stop::fault)
    }

    async fn step(&mut self) -> Result<(), Fault<Infallible>> {
        self.budget.fuel(self.host, 1).await.map_err(Stop::fault)
    }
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
        H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
    {
        let result = pin!(self.stage(host, budget, heap, source, flags)).await?;
        match result {
            Ok(id) => Ok(BuiltinStep::Return(Value::Object(id))),
            Err(reason) => pin!(reason.raise(host, budget, heap)).await,
        }
    }

    pub async fn stage<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Option<Value>,
        flags: Option<Value>,
    ) -> Result<Result<ObjectId, Rejection>, Fault<H::Error>>
    where
        H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
    {
        let Some(source) = Argument::new(source)? else {
            return Ok(Err(Rejection::Type));
        };
        let Some(flags) = Argument::new(flags)? else {
            return Ok(Err(Rejection::Type));
        };
        let syntax = if let Some(text) = PatternSource::new(source.units(heap)?, flags.units(heap)?)
        {
            let (text, mut storage, mut guard) = pin!(text.reserve(host, budget)).await?;
            match pin!(text.check(host, &mut guard, storage.as_mut())).await {
                Ok(result) => result.err(),
                Err(error) => return Err(error.widen()),
            }
        } else {
            Some(Syntax::Pattern)
        };
        // Releasing the host's scratch storage can make cancellation visible.
        budget.check(host)?;
        match syntax {
            Some(Syntax::Pattern | Syntax::AtomCharacter | Syntax::Quantifier) => {
                return Ok(Err(Rejection::Syntax));
            }
            Some(Syntax::Backreference) => return Ok(Err(Rejection::Backreference)),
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
    ) -> Result<Result<ObjectId, Rejection>, Fault<H::Error>>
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
                Ok(Ok(id))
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
                    Ok(Ok(id))
                } else {
                    // Annex B replaces the matcher before setting lastIndex,
                    // even if strict assignment to that property throws.
                    batch.commit_kind(host, budget, id, kind)?;
                    Ok(Err(Rejection::Type))
                }
            }
        }
    }
}

/// A clone can run inside an unpublished heap batch. Only a reason, never
/// an exception allocated in that batch, may survive a rollback.
#[derive(Debug)]
pub enum Rejection {
    Type,
    Syntax,
    Backreference,
}

impl Rejection {
    pub async fn raise<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Type => Ok(BuiltinStep::Error(ErrorKind::Type)),
            Self::Syntax => Ok(BuiltinStep::Error(ErrorKind::Syntax)),
            Self::Backreference => {
                let issue = Diagnostic::Syntax(Syntax::Backreference.message());
                let id = pin!(issue.create(host, budget, heap)).await?;
                Ok(BuiltinStep::Throw(Value::Object(id)))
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
    H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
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
