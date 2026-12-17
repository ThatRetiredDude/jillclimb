//! Construction of integer-indexed views and their backing buffers.
#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_binary::{ElementType, Numeric};
use jillclimb_buffer_builtin::{Backing, Failure, Inputs};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind, index_units};
use jillclimb_intrinsic::{
    ArrayMethod, Builtin, Intrinsic, Role, TypedArrayMethod, WellKnownSymbol,
};
use jillclimb_length::Length;
use jillclimb_policy::{Fault, Resource};
use jillclimb_to_object::get_prototype_from_constructor;
use jillclimb_typed_array::{Buffer, TypedArray};
use jillclimb_uint8_codec::Decoded;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};
use jillclimb_view_access::{Indexed, ORDER, Views, numeric};

/// Both directions of ECMA-262 Table 71.
macro_rules! names {
    ($($element:ident => $constructor:ident),+ $(,)?) => {
        pub const fn constructor(element: ElementType) -> Builtin {
            Builtin::TypedArray(match element {
                $(ElementType::$element => TypedArrayMethod::$constructor,)+
            })
        }

        pub const fn element(method: TypedArrayMethod) -> Option<ElementType> {
            $(if matches!(method, TypedArrayMethod::$constructor) {
                return Some(ElementType::$element);
            })+
            None
        }
    }
}

/// The element kind and the prototype resolved for a concrete constructor.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub element: ElementType,
    pub prototype: ObjectId,
}

impl Layout {
    pub const fn allocate(self, length: usize, source: Source<'_>) -> Creation<'_> {
        Creation::Allocate {
            prototype: self.prototype,
            element: self.element,
            length,
            source,
        }
    }

    pub fn copy<E>(self, indexed: Indexed) -> Result<Creation<'static>, Failure<E>> {
        let shape = indexed.backing.shape;
        indexed.view.bounds(shape)?;
        let source = Source::View(indexed, Selection::Raw);
        Ok(self.allocate(indexed.view.length(shape), source))
    }

    /// Alignment precedes length conversion, even for a detached buffer.
    pub const fn offset<E>(self, offset: usize) -> Result<usize, Failure<E>> {
        if !offset.is_multiple_of(self.element.size()) {
            return Err(Failure::Guest(ErrorKind::Range));
        }
        Ok(offset)
    }

    pub fn alias<E>(
        self,
        backing: Backing,
        offset: usize,
        length: Option<usize>,
    ) -> Result<Creation<'static>, Failure<E>> {
        let view = TypedArray::new(self.element, backing.shape, offset, length)?;
        Ok(Creation::Alias {
            prototype: self.prototype,
            buffer: backing.object,
            view,
        })
    }
}

pub enum Creation<'a> {
    Alias {
        prototype: ObjectId,
        buffer: ObjectId,
        view: TypedArray,
    },
    Allocate {
        prototype: ObjectId,
        element: ElementType,
        length: usize,
        source: Source<'a>,
    },
}

impl Creation<'_> {
    /// Reserve data and both heap objects before publishing either identity.
    /// No partially initialized element is reachable when conversion fails.
    pub async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<ObjectId, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = state.host;
        let (prototype, element, length, source) = match self {
            Self::Alias {
                prototype,
                buffer,
                view,
            } => {
                pin!(state.heap.reserve(host, state.budget, 1, 0)).await?;
                let kind = ObjectKind::TypedArray { buffer, view };
                return Ok(state
                    .heap
                    .create_object(host, state.budget, kind, Some(prototype))?);
            }
            Self::Allocate {
                prototype,
                element,
                length,
                source,
            } => (prototype, element, length, source),
        };
        let bytes = length.checked_mul(element.size()).ok_or(Fault::Overflow)?;
        let shape = Buffer::new(bytes, None)?;
        if !Buffers::<H>::addressable(shape) {
            state.budget.check(host)?;
            return Err(Failure::Guest(ErrorKind::Range));
        }
        let view = TypedArray::new(element, shape, 0, Some(length))?;
        let base = state.heap.intrinsic(Intrinsic::ArrayBufferPrototype)?;
        let pending = pin!(state.buffers.prepare(host, state.budget, shape)).await?;
        // InitializeTypedArrayFromTypedArray allocates before comparing
        // content types, even for a copy containing no elements.
        if let Source::View(indexed, Selection::Raw) = &source
            && indexed.view.element().is_bigint() != element.is_bigint()
        {
            drop(pending);
            state.budget.check(host)?;
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let mut pending = pin!(pending.initialize_async(async |buffers, bytes, budget| {
            let mut input = Inputs {
                host,
                budget,
                heap: state.heap,
                buffers,
            };
            pin!(source.initialize(&mut input, state.integers, element, bytes)).await
        }))
        .await?;
        pin!(state.heap.reserve(host, pending.budget(), 2, 0)).await?;
        let mut batch = state.heap.batch();
        let kind = ObjectKind::ArrayBuffer(pending.id());
        let buffer = batch.create_object(host, pending.budget(), kind, Some(base))?;
        let kind = ObjectKind::TypedArray { buffer, view };
        let object = batch.create_object(host, pending.budget(), kind, Some(prototype))?;
        pending.commit()?;
        batch.commit();
        Ok(object)
    }
}

/// Only a primitive first argument is converted before prototype lookup.
#[derive(Clone, Copy, Debug)]
pub enum Argument {
    Length(usize),
    Object(ObjectId),
}

impl Argument {
    pub fn new<H>(input: &mut Inputs<'_, H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        if let Value::Object(object) = value {
            Ok(Self::Object(object))
        } else {
            Ok(Self::Length(input.index(value)?))
        }
    }
}

pub enum Source<'a> {
    Zeros,
    Decoded(StringId, Decoded),
    View(Indexed, Selection),
    Object(ObjectId),
    List(&'a [Value]),
}

impl Source<'_> {
    async fn initialize<H>(
        &self,
        input: &mut Inputs<'_, H>,
        integers: &BigInts<H>,
        element: ElementType,
        bytes: &mut [u8],
    ) -> Result<(), Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if matches!(self, Self::Zeros) {
            return Ok(());
        }
        if let Self::Decoded(string, plan) = *self {
            if element != ElementType::Uint8 || plan.invalid() {
                return Err(Fault::InvalidState.into());
            }
            plan.write(input.host, input.budget, input.heap.string(string)?, bytes)?;
            return Ok(());
        }
        let chunks = bytes.chunks_exact_mut(element.size());
        for (k, out) in (0..chunks.len()).zip(chunks) {
            // Keep only the private destination and the next index across
            // the wait. Acquire any shared source lane after payment.
            input.budget.charge_fuel(input.host, 1).await?;
            let value = match *self {
                Self::View(_, Selection::With { index, value }) if k == index => value,
                Self::View(indexed, Selection::With { .. })
                    if indexed.view.index(indexed.backing.shape, k).is_none() =>
                {
                    // Conversion may have shrunk a length-tracking source.
                    numeric(
                        input.host,
                        input.budget,
                        input.heap,
                        integers,
                        element,
                        Value::Undefined,
                    )?
                }
                Self::View(indexed, selection) => {
                    let shape = indexed.backing.shape;
                    let src_type = indexed.view.element();
                    let position = match selection {
                        Selection::Reverse => indexed
                            .view
                            .length(shape)
                            .checked_sub(k)
                            .and_then(|n| n.checked_sub(1))
                            .ok_or(Fault::InvalidState)?,
                        Selection::Raw | Selection::With { .. } | Selection::Values => k,
                    };
                    let range = indexed
                        .view
                        .index(shape, position)
                        .ok_or(Fault::InvalidState)?;
                    if matches!(selection, Selection::Raw | Selection::Reverse)
                        && src_type == element
                    {
                        // Keep raw encodings, including NaN payloads.
                        input
                            .buffers
                            .read(input.host, indexed.backing.id, range, out)?;
                        continue;
                    }
                    let mut bytes = [0; 8];
                    let raw = bytes
                        .get_mut(..src_type.size())
                        .ok_or(Fault::InvalidState)?;
                    input
                        .buffers
                        .read(input.host, indexed.backing.id, range, raw)?;
                    src_type.get(raw, ORDER).map_err(|_| Fault::InvalidState)?
                }
                Self::Object(object) => {
                    let value = item(input, object, k)?;
                    numeric(
                        input.host,
                        input.budget,
                        input.heap,
                        integers,
                        element,
                        value,
                    )?
                }
                Self::List(values) => {
                    let value = *values.get(k).ok_or(Fault::InvalidState)?;
                    numeric(
                        input.host,
                        input.budget,
                        input.heap,
                        integers,
                        element,
                        value,
                    )?
                }
                Self::Zeros | Self::Decoded(..) => return Err(Fault::InvalidState.into()),
            };
            element
                .set(out, ORDER, value)
                .map_err(|_| Fault::InvalidState)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Selection {
    Raw,
    Values,
    Reverse,
    With { index: usize, value: Numeric },
}

names! {
    Int8 => Int8Array,
    Uint8 => Uint8Array,
    Uint8Clamped => Uint8ClampedArray,
    Int16 => Int16Array,
    Uint16 => Uint16Array,
    Int32 => Int32Array,
    Uint32 => Uint32Array,
    BigInt64 => BigInt64Array,
    BigUint64 => BigUint64Array,
    Float16 => Float16Array,
    Float32 => Float32Array,
    Float64 => Float64Array,
}

pub const fn default_prototype<E>(element: ElementType) -> Result<Intrinsic, Fault<E>> {
    let Role::Constructor { prototype, .. } = constructor(element).definition().role else {
        return Err(Fault::InvalidState);
    };
    Ok(prototype)
}

/// Direct construction when no guest call or iterator work window is required.
pub fn construct<'a, H>(
    state: &mut Views<'_, H>,
    element: ElementType,
    call: Call<'a>,
) -> Result<Creation<'a>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let target = call.new_target.ok_or(Failure::Guest(ErrorKind::Type))?;
    let default = default_prototype(element)?;
    let argument = Argument::new(&mut state.inputs(), call.arg(0))?;
    let prototype =
        get_prototype_from_constructor(state.host, state.budget, state.heap, target, default)?;
    let layout = Layout { element, prototype };
    let object = match argument {
        Argument::Length(n) => return Ok(layout.allocate(n, Source::Zeros)),
        Argument::Object(id) => id,
    };
    let kind = state.heap.kind(object)?;
    if matches!(kind, ObjectKind::ArrayBuffer(_)) {
        let mut input = state.inputs();
        let offset = layout.offset(input.index(call.arg(1))?)?;
        let length = input.optional_index(call.arg(2))?;
        return layout.alias(input.buffer(Value::Object(object))?, offset, length);
    }
    if matches!(kind, ObjectKind::TypedArray { .. }) {
        return layout.copy(state.indexed(object)?);
    }
    let (length, source) = elements(state, object, element)?;
    Ok(layout.allocate(length, source))
}

/// Direct factory calls are limited to inert inputs. The VM routes
/// factories that can invoke guest code through a native work frame.
pub fn factory<'a, H>(
    state: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'a>,
) -> Result<Creation<'a>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let Value::Object(target) = call.receiver else {
        return Err(Failure::Guest(ErrorKind::Type));
    };
    let kind = state.heap.kind(target)?;
    let ObjectKind::Builtin(Builtin::TypedArray(concrete)) = kind else {
        if !kind.is_callable() || matches!(kind,ObjectKind::Builtin(b) if !b.is_constructor()) {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        return Err(Fault::Unsupported.into());
    };
    let element = element(concrete).ok_or(Failure::Guest(ErrorKind::Type))?;
    let (length, source) = if method == TypedArrayMethod::Of {
        (call.args.len(), Source::List(call.args))
    } else {
        let mapper = call.arg(1);
        if !matches!(mapper, Value::Undefined) {
            if !matches!(mapper,Value::Object(mapper) if state.heap.kind(mapper)?.is_callable()) {
                return Err(Failure::Guest(ErrorKind::Type));
            }
            return Err(Fault::Unsupported.into());
        }
        let value = call.arg(0);
        let Value::Object(object) = value else {
            if matches!(value, Value::Null | Value::Undefined) {
                return Err(Failure::Guest(ErrorKind::Type));
            }
            return Err(Fault::Unsupported.into());
        };
        elements(state, object, element)?
    };
    let default = default_prototype(element)?;
    let prototype =
        get_prototype_from_constructor(state.host, state.budget, state.heap, target, default)?;
    Ok(Layout { element, prototype }.allocate(length, source))
}

fn elements<'a, H>(
    state: &mut Views<'_, H>,
    object: ObjectId,
    element: ElementType,
) -> Result<(usize, Source<'a>), Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let key = PropertyKey::Symbol(state.heap.well_known(WellKnownSymbol::Iterator)?);
    let Get::Value(iterator) =
        jillclimb_access::get(state.host, state.budget, state.heap, object, key)?
    else {
        return Err(Fault::Unsupported.into());
    };
    let iterated = !matches!(iterator, Value::Null | Value::Undefined);
    if iterated {
        let Value::Object(id) = iterator else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        let kind = state.heap.kind(id)?;
        if !kind.is_callable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let typed = matches!(state.heap.kind(object)?, ObjectKind::TypedArray { .. });
        if matches!(
            kind,
            ObjectKind::Builtin(Builtin::TypedArray(TypedArrayMethod::Values))
        ) {
            if !typed {
                return Err(Failure::Guest(ErrorKind::Type));
            }
        } else if !matches!(
            kind,
            ObjectKind::Builtin(Builtin::Array(ArrayMethod::Values))
        ) {
            return Err(Fault::Unsupported.into());
        }
        let prototype = state.heap.intrinsic(Intrinsic::ArrayIteratorPrototype)?;
        let next = state
            .inputs()
            .property(prototype, &b"next".map(u16::from))?;
        let Value::Object(next) = next else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        let kind = state.heap.kind(next)?;
        if !kind.is_callable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        if !matches!(kind, ObjectKind::Builtin(Builtin::Array(ArrayMethod::Next))) {
            return Err(Fault::Unsupported.into());
        }
        if typed {
            let indexed = state.indexed(object)?;
            indexed.view.bounds(indexed.backing.shape)?;
            let length = indexed.view.length(indexed.backing.shape);
            if length != 0 && indexed.view.element().is_bigint() != element.is_bigint() {
                return Err(Failure::Guest(ErrorKind::Type));
            }
            return Ok((length, Source::View(indexed, Selection::Values)));
        }
    }
    let mut input = state.inputs();
    let value = input.property(object, &b"length".map(u16::from))?;
    let length = Length::from_number(input.number(value)?).get();
    if iterated {
        // All iteration precedes coercion. The default iterator is inert
        // only if every Get can finish without a guest call.
        for k in 0..length {
            item(&mut input, object, k)?;
        }
    }
    Ok((length, Source::Object(object)))
}

pub fn item<H>(
    input: &mut Inputs<'_, H>,
    object: ObjectId,
    k: usize,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    input.budget.charge(input.host, Resource::Fuel, 1)?;
    let mut digits = [0; 20];
    let key = index_units(k, &mut digits).ok_or(Fault::Overflow)?;
    input.property(object, key)
}
