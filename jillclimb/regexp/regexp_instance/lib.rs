//! Construction and internal slots of ECMAScript regular expressions.
#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::{Text, to_boolean};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, WellKnownSymbol};
use length::Length;
use policy::{Budget, Fault, Host, Reservation, Resource};
use property::{Descriptor, Kind};
use regexp::{Error, Flags, Pattern};
use regexp_get::data;
use regexp_host::{PatternHost, PatternSlot};
use to_object::get_prototype_from_constructor;
use value::{ObjectId, PropertyKey, StringId, Value};

pub use regexp_get::{get_flags, read};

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

    pub async fn reserve<'b, H>(
        &self,
        host: &H,
        budget: &'b mut Budget,
    ) -> Result<(H::PatternBuffer, Reservation<'b>), Fault<H::Error>>
    where
        H: PatternHost,
    {
        let count = regexp::capacity(self.units.len()).ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::Fuel, count)?;
        budget
            .storage(host, count, || host.regexp_pattern(count))
            .await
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
        match regexp::parse(self.units, self.flags, slots, || {
            budget.charge(host, Resource::Fuel, 1)
        }) {
            Ok(pattern) => Ok(Some(pattern)),
            Err(Error::Syntax) => Ok(None),
            Err(error) => Err(fault(error)),
        }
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
        let Some(value) = coerce::to_number(host, budget, heap, self.value)? else {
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
        heap.define(host, budget, id, self.key, property::Partial::value(value))
    }
}

enum Target {
    Fresh(ObjectId),
    Recompile(ObjectId),
}

impl Target {
    async fn initialize<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Value,
        flags: Value,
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
        let valid = if let Some(text) = PatternSource::new(source.units(heap)?, flags.units(heap)?)
        {
            let (mut storage, mut guard) = text.reserve(host, budget).await?;
            text.parse(host, &mut guard, storage.as_mut())?.is_some()
        } else {
            false
        };
        // Releasing the host's scratch storage can make cancellation visible.
        budget.check(host)?;
        if !valid {
            return Ok(SYNTAX_ERROR);
        }
        let mut slots: usize = 0;
        let mut units: usize = 0;
        if let Self::Fresh(_) = self {
            // Object, lastIndex key and lastIndex property.
            slots = 3;
            units = LAST_INDEX.len();
        }
        for value in [&source, &flags] {
            if !matches!(value, Argument::Existing(_)) {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                units = units
                    .checked_add(value.units(heap)?.len())
                    .ok_or(Fault::Overflow)?;
            }
        }
        heap.reserve(host, budget, slots, units).await?;
        let mut batch = heap.batch();
        let source = source.intern(host, budget, &mut batch)?;
        let flags = flags.intern(host, budget, &mut batch)?;
        let kind = ObjectKind::RegExp { source, flags };
        match self {
            Self::Fresh(prototype) => {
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
                batch.commit();
                Ok(BuiltinStep::Return(Value::Object(id)))
            }
            Self::Recompile(id) => {
                let last = LastIndex::get(host, budget, &batch, id)?;
                if last.writable {
                    batch.commit_set(host, budget, id, last.key, Value::Number(0.0))?;
                } else {
                    batch.commit();
                }
                // Annex B RegExpInitialize changes the slots even if setting
                // a non-writable lastIndex throws. There is no intervening call.
                heap.set_kind(id, kind)?;
                if last.writable {
                    Ok(BuiltinStep::Return(Value::Object(id)))
                } else {
                    Ok(TYPE_ERROR)
                }
            }
        }
    }
}

/// Keep conversions private until syntax, storage and quota checks succeed.
enum Argument {
    Existing(StringId),
    Empty,
    Converted(Text),
}

impl Argument {
    fn new<E>(value: Value) -> Result<Option<Self>, Fault<E>> {
        if let Value::String(id) = value {
            return Ok(Some(Self::Existing(id)));
        }
        if matches!(value, Value::Undefined) {
            return Ok(Some(Self::Empty));
        }
        Ok(Text::new(value)?.map(Self::Converted))
    }

    fn units<'a, H>(&'a self, heap: &'a Heap<H>) -> Result<&'a [u16], Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Empty => Ok(&[]),
            Self::Existing(id) => heap.string(*id),
            Self::Converted(text) => text.units(heap.strings()?),
        }
    }

    fn intern<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Empty => heap.intern(host, budget, &[]),
            Self::Existing(id) => Ok(id),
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
    Target::Fresh(prototype)
        .initialize(
            host,
            budget,
            heap,
            Value::String(source),
            Value::String(flags),
        )
        .await
}

pub async fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    let pattern = call.arg(0);
    let mut source = pattern;
    let mut flags = call.arg(1);
    if let Value::Object(id) = pattern {
        let regexp = is_regexp(host, budget, heap, id)?;
        if regexp && call.new_target.is_none() && matches!(flags, Value::Undefined) {
            let ctor = read(host, budget, heap, id, &b"constructor".map(u16::from))?;
            if ctor.same_value(Value::Object(heap.intrinsic(Intrinsic::RegExp)?)) {
                return Ok(BuiltinStep::Return(pattern));
            }
        }
        let (text, original) = object_source(host, budget, heap, id, regexp)?;
        source = text;
        if matches!(flags, Value::Undefined) {
            if let Some(original) = original {
                flags = Value::String(original);
            } else if regexp {
                flags = read(host, budget, heap, id, &b"flags".map(u16::from))?;
            }
        }
    }
    let prototype = if let Some(target) = call.new_target {
        get_prototype_from_constructor(host, budget, heap, target, Intrinsic::RegExpPrototype)?
    } else {
        heap.intrinsic(Intrinsic::RegExpPrototype)?
    };
    Target::Fresh(prototype)
        .initialize(host, budget, heap, source, flags)
        .await
}

/// Resolve intrinsic construction with an explicit flags argument. Native
/// split can keep an inaccessible matcher's slots in temporary storage.
/// Even a branded receiver must observe the match symbol and new prototype.
pub fn clone_arguments<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    target: ObjectId,
) -> Result<(ObjectId, Value), Fault<H::Error>>
where
    H: HeapHost,
{
    let regexp = is_regexp(host, budget, heap, receiver)?;
    let (source, _) = object_source(host, budget, heap, receiver, regexp)?;
    let prototype =
        get_prototype_from_constructor(host, budget, heap, target, Intrinsic::RegExpPrototype)?;
    Ok((prototype, source))
}

fn object_source<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
    regexp: bool,
) -> Result<(Value, Option<StringId>), Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::RegExp { source, flags } = heap.kind(id)? {
        return Ok((Value::String(source), Some(flags)));
    }
    let source = if regexp {
        read(host, budget, heap, id, &b"source".map(u16::from))?
    } else {
        Value::Object(id)
    };
    Ok((source, None))
}

pub async fn compile<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if !matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
        return Ok(TYPE_ERROR);
    }
    let mut source = call.arg(0);
    let mut flags = call.arg(1);
    if let Value::Object(id) = source
        && let ObjectKind::RegExp {
            source: original_source,
            flags: original_flags,
        } = heap.kind(id)?
    {
        if !matches!(flags, Value::Undefined) {
            return Ok(TYPE_ERROR);
        }
        source = Value::String(original_source);
        flags = Value::String(original_flags);
    }
    Target::Recompile(receiver)
        .initialize(host, budget, heap, source, flags)
        .await
}

/// Strictly assign +0 to a possibly inherited or absent `lastIndex`.
/// Even on an ordinary object a symbol method can perform this write
/// before `RegExpExec` throws for missing internal slots.
pub async fn reset<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = LAST_INDEX.map(u16::from);
    let key = if let Some(key) = heap.find(host, budget, &name)? {
        key
    } else {
        if !heap.extensible(id)? {
            return Ok(false);
        }
        heap.reserve(host, budget, 2, name.len()).await?;
        heap.intern(host, budget, &name)?
    };
    let key = PropertyKey::String(key);
    let action = access::prepare_set(
        host,
        budget,
        heap,
        id,
        key,
        Value::Number(0.0),
        Value::Object(id),
    )?;
    match action {
        access::Set::Reject => Ok(false),
        // TODO(anp) invoke guest setters through the VM.
        access::Set::Setter(_) => Err(Fault::Unsupported),
        access::Set::Define {
            object,
            descriptor,
            create,
        } => {
            if create {
                heap.reserve(host, budget, 1, 0).await?;
            }
            heap.define(host, budget, object, key, descriptor)
        }
    }
}

pub fn is_regexp<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Match)?);
    let matcher = data(heap.lookup(host, budget, id, key)?)?;
    if matches!(matcher, Value::Undefined) {
        return Ok(matches!(heap.kind(id)?, ObjectKind::RegExp { .. }));
    }
    to_boolean(heap, matcher)
}

pub fn fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Work(fault) => fault,
        Error::Syntax | Error::InvalidState => Fault::InvalidState,
        Error::Capacity => Fault::Capacity,
        Error::Overflow => Fault::Overflow,
        Error::Unsupported => Fault::Unsupported,
    }
}
