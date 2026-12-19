//! Validation and atomic changes to the internal slots of regular expressions.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, LAST_INDEX, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Resource, Stop};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp::{Error, Flags, Pattern, Syntax, Work};
use jillclimb_regexp_host::{
    PatternAccess, PatternBuffer, PatternExtent, PatternSlot, PatternStorage, fault,
};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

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

    /// Keep the buffer in the caller's frame. Dropping `storage` releases
    /// the charge even if borrowing the provider's next view fails.
    pub async fn reserve<'b, 'n, H>(
        &self,
        host: &H,
        budget: &'b mut Budget,
        storage: &'n mut Option<PatternStorage<'b, PatternBuffer<H>>>,
    ) -> Result<Prepared<'a, 'n>, Fault<H::PatternError>>
    where
        H: PatternAccess,
    {
        let extent = pin!(self.measure(host, budget))
            .await
            .map_err(Fault::widen)?;
        let buffer = storage.insert(pin!(extent.reserve(host, budget)).await?);
        let (slots, budget) = buffer.view(host).map_err(Fault::widen)?;
        Ok(Prepared {
            source: *self,
            slots,
            budget,
        })
    }

    async fn measure(
        self,
        host: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<PatternExtent, Fault<Infallible>> {
        // Prepay for the full spelling, including the sizing scan.
        let work = PatternExtent::for_units(self.units.len())?;
        budget.fuel(host, work.slots()).await.map_err(Stop::fault)?;
        PatternExtent::for_pattern(self.units, self.flags, || budget.poll(host))
    }
}

/// A single parse of the source used to measure this checked borrow.
/// The resulting pattern borrows the reservation, never the heap source.
pub struct Prepared<'a, 'n> {
    source: PatternSource<'a>,
    slots: &'n mut [PatternSlot],
    budget: &'n mut Budget,
}

impl<'n> Prepared<'_, 'n> {
    pub async fn parse_original(
        self,
        host: &impl Cancellation,
    ) -> Result<(Pattern<'n>, &'n mut Budget), Fault<Infallible>> {
        let (pattern, budget) = pin!(self.check(host)).await?;
        Ok((pattern.map_err(|_| Fault::InvalidState)?, budget))
    }

    /// Only a syntax error returns `None`. All other failures are terminal.
    pub async fn parse(
        self,
        host: &impl Cancellation,
    ) -> Result<(Option<Pattern<'n>>, &'n mut Budget), Fault<Infallible>> {
        let (pattern, budget) = pin!(self.check(host)).await?;
        Ok((pattern.ok(), budget))
    }

    async fn check(
        self,
        host: &impl Cancellation,
    ) -> Result<(Result<Pattern<'n>, Syntax>, &'n mut Budget), Fault<Infallible>> {
        let work = Fuel {
            host,
            budget: self.budget,
        };
        let result = pin!(jillclimb_regexp::parse_runtime(
            self.source.units,
            self.source.flags,
            self.slots,
            work
        ))
        .await;
        match result {
            Ok(pattern) => Ok((Ok(pattern), self.budget)),
            Err(Error::Syntax(cause)) => Ok((Err(cause), self.budget)),
            Err(error) => Err(fault(error)),
        }
    }
}

struct Fuel<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<H: Cancellation> jillclimb_regexp::Tick for Fuel<'_, H> {
    type Error = Fault<Infallible>;

    fn tick(&mut self) -> Result<(), Fault<Infallible>> {
        self.budget
            .spend(self.host, Resource::Fuel, 1)
            .map_err(Stop::fault)
    }
}

impl<H: Cancellation> Work for Fuel<'_, H> {
    async fn step(&mut self) -> Result<(), Fault<Infallible>> {
        self.budget.fuel(self.host, 1).await.map_err(Stop::fault)
    }
}

/// A non-configurable, non-enumerable own data property. Its value may
/// be any guest value and the guest can make it non-writable.
pub struct LastIndex {
    name: StringId,
    pub value: Value,
    writable: bool,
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
        let name = heap
            .find(host, budget, &LAST_INDEX.map(u16::from))?
            .ok_or(Fault::InvalidState)?;
        let key = PropertyKey::String(name);
        let Some(Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data { value, writable },
        }) = heap.own(host, budget, id, key)?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            name,
            value,
            writable,
        })
    }

    pub const fn key(&self) -> PropertyKey {
        PropertyKey::String(self.name)
    }

    pub const fn writable(&self) -> bool {
        self.writable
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
    /// A detached observation cannot authorize a write. Resolve the key and
    /// writability together on the receiving heap.
    pub fn set<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
        value: Value,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let last = Self::get(host, budget, heap, id)?;
        budget.check(host)?;
        if !last.writable {
            return Ok(false);
        }
        heap.define(
            host,
            budget,
            id,
            last.key(),
            jillclimb_property::Partial::value(value),
        )
    }
}

/// A read outside a private batch that can be used to stage a match.
/// Collection or restore can reuse both the property and the receiver slot.
pub struct MatchIndex {
    receiver: PendingGetter<ObjectId>,
    index: LastIndex,
}

impl MatchIndex {
    pub fn get<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let index = LastIndex::get(host, budget, heap, id)?;
        let receiver = heap.suspend_getter(id)?;
        Ok(Self { receiver, index })
    }

    pub const fn index(&self) -> &LastIndex {
        &self.index
    }

    /// Use the result of guest coercion without replacing the observed
    /// property or its writability.
    pub const fn converted(&mut self, value: Value) {
        self.index.value = value;
    }

    pub fn receiver<H>(&self, heap: &Heap<H>) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let id = self.receiver.enter(heap)?;
        if heap.string(self.index.name)? != LAST_INDEX.map(u16::from) {
            return Err(Fault::InvalidState);
        }
        Ok(id)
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
            let mut storage = None;
            let prepared = pin!(text.reserve(host, budget, &mut storage)).await?;
            match pin!(prepared.check(host)).await {
                Ok((result, _)) => result.err(),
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
            Self::Fresh { prototype, legacy } => batch
                .commit_matcher(host, budget, Some(prototype), source, flags, legacy)
                .map(Ok),
            Self::Recompile(id) => {
                if batch.commit_recompile(host, budget, id, source, flags)? {
                    Ok(Ok(id))
                } else {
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
