//! Construction of integer-indexed views and their backing buffers.
#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_binary::{ElementType, Numeric};
use jillclimb_buffer_builtin::{Failure, Inputs};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind, index_units};
use jillclimb_intrinsic::{
    ArrayMethod, Builtin, Intrinsic, Role, TypedArrayMethod, WellKnownSymbol,
};
use jillclimb_length::{Length, absolute_index};
use jillclimb_policy::{Fault, Resource};
use jillclimb_to_object::get_prototype_from_constructor;
use jillclimb_typed_array::Buffer;
use jillclimb_uint8_codec::{Decode, Decoded};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};
use jillclimb_view_access::{Indexed, ORDER, Views, encode};
use jillclimb_view_reference::Pending;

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
    pub fn zeros<H>(
        self,
        state: &mut Views<'_, H>,
        length: usize,
    ) -> Result<Creation<'static>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        Creation::new(state, Plan::Zeros(self, length))
    }

    pub fn list<'a, H>(
        self,
        state: &mut Views<'_, H>,
        values: &'a [Value],
    ) -> Result<Creation<'a>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        Creation::new(state, Plan::Elements(self, Source::List(values)))
    }

    pub fn copy<H>(
        self,
        state: &mut Views<'_, H>,
        object: ObjectId,
    ) -> Result<Creation<'static>, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let indexed = state.indexed(object)?;
        let shape = indexed.backing.shape;
        indexed.view.bounds(shape)?;
        let source = Source::View(indexed, Selection::Raw);
        Ok(Creation::new(state, Plan::Elements(self, source))?)
    }

    /// Alignment precedes length conversion, even for a detached buffer.
    pub const fn offset<E>(self, offset: usize) -> Result<usize, Failure<E>> {
        if !offset.is_multiple_of(self.element.size()) {
            return Err(Failure::Guest(ErrorKind::Range));
        }
        Ok(offset)
    }

    pub fn alias<H>(
        self,
        state: &mut Views<'_, H>,
        buffer: ObjectId,
        offset: usize,
        length: Option<usize>,
    ) -> Result<Creation<'static>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        Creation::new(
            state,
            Plan::Alias {
                layout: self,
                buffer,
                offset,
                length,
            },
        )
    }
}

/// An alias binds its backing and layout. Element lists and unchanged
/// views determine their own allocation length. Every retained ID remains
/// scoped to the issuing heap and integer table until publication.
pub struct Creation<'a>(Pending<Plan<'a>>);

enum Plan<'a> {
    /// Static `Uint8Array` decoding determines both the element and length.
    Decode(StringId, Decode),
    Alias {
        layout: Layout,
        buffer: ObjectId,
        offset: usize,
        length: Option<usize>,
    },
    Zeros(Layout, usize),
    Elements(Layout, Source<'a>),
}

impl<'a> Creation<'a> {
    fn new<H>(state: &mut Views<'_, H>, plan: Plan<'a>) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        state.heap.check_payer(state.budget)?;
        Ok(Self(Pending::new(state, plan)?))
    }
}

impl Creation<'static> {
    pub fn decode<H>(
        state: &mut Views<'_, H>,
        string: StringId,
        codec: Decode,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        Self::new(state, Plan::Decode(string, codec))
    }

    pub fn reverse<H>(state: &mut Views<'_, H>, object: ObjectId) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let indexed = state.indexed(object)?;
        let shape = indexed.backing.shape;
        indexed.view.bounds(shape)?;
        Length::new(indexed.view.length(shape)).ok_or(Fault::Overflow)?;
        let element = indexed.view.element();
        let prototype = state.heap.intrinsic(default_prototype(element)?)?;
        let layout = Layout { element, prototype };
        Ok(Self::new(
            state,
            Plan::Elements(layout, Source::View(indexed, Selection::Reverse)),
        )?)
    }
}

impl Creation<'_> {
    /// Reserve data and both heap objects before publishing either identity.
    /// No partially initialized element is reachable when conversion fails.
    pub async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<ObjectId, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = state.host;
        let (prototype, element, length, source) = match self.0.enter(state)? {
            Plan::Decode(string, codec) => {
                let input = state.heap.string(string)?;
                let plan = codec.measure(host, state.budget, input, input.len())?;
                if plan.invalid() {
                    return Err(Failure::Guest(ErrorKind::Syntax));
                }
                (
                    state.heap.intrinsic(Intrinsic::Uint8ArrayPrototype)?,
                    ElementType::Uint8,
                    plan.written(),
                    Initializer::Decoded(plan),
                )
            }
            Plan::Alias {
                layout,
                buffer,
                offset,
                length,
            } => {
                let request = jillclimb_heap::BufferAlias::Elements {
                    element: layout.element,
                    byte_offset: offset,
                    length,
                };
                return Ok(pin!(state.heap.create_buffer_alias(
                    host,
                    state.budget,
                    state.buffers,
                    buffer,
                    request,
                    Some(layout.prototype)
                ))
                .await??);
            }
            Plan::Zeros(layout, length) => {
                (layout.prototype, layout.element, length, Initializer::Zeros)
            }
            Plan::Elements(layout, source) => (
                layout.prototype,
                layout.element,
                source.length(),
                Initializer::Elements(source),
            ),
        };
        let bytes = length.checked_mul(element.size()).ok_or(Fault::Overflow)?;
        let shape = Buffer::new(bytes, None)?;
        if !Buffers::<H>::addressable(shape) {
            state.budget.check(host)?;
            return Err(Failure::Guest(ErrorKind::Range));
        }
        let base = state.heap.intrinsic(Intrinsic::ArrayBufferPrototype)?;
        let pending = pin!(state.buffers.prepare(host, state.budget, shape)).await?;
        // InitializeTypedArrayFromTypedArray allocates before comparing
        // content types, even for a copy containing no elements.
        if let Initializer::Elements(Source::View(indexed, Selection::Raw)) = &source
            && indexed.view.element().is_bigint() != element.is_bigint()
        {
            drop(pending);
            state.budget.check(host)?;
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let pending = pin!(pending.initialize_async(async |buffers, bytes, budget| {
            let source = match source {
                Initializer::Zeros => return Ok(()),
                Initializer::Decoded(plan) => {
                    plan.write(host, budget, bytes)?;
                    return Ok(());
                }
                Initializer::Elements(source) => source,
            };
            let mut input = Inputs {
                host,
                budget,
                heap: state.heap,
                buffers,
            };
            pin!(source.initialize(&mut input, state.integers, element, bytes)).await
        }))
        .await?;
        Ok(pin!(
            state
                .heap
                .publish_buffer(pending.ready(), Some(base), Some((element, prototype)))
        )
        .await?)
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

enum Initializer<'a> {
    Zeros,
    Elements(Source<'a>),
    Decoded(Decoded<'a>),
}

enum Source<'a> {
    View(Indexed, Selection),
    Object(ObjectId, usize),
    List(&'a [Value]),
}

impl Source<'_> {
    fn length(&self) -> usize {
        match *self {
            Self::Object(_, length) => length,
            Self::List(values) => values.len(),
            Self::View(_, Selection::With { length, .. }) => length.get(),
            Self::View(indexed, Selection::Reverse | Selection::Raw | Selection::Values) => {
                indexed.view.length(indexed.backing.shape)
            }
        }
    }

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
        let chunks = bytes.chunks_exact_mut(element.size());
        for (k, out) in (0..chunks.len()).zip(chunks) {
            // Reacquire the shared source only after its read is funded.
            input.budget.charge_fuel(input.host, 1).await?;
            let mut dest = element.zero();
            let primitive = match *self {
                Self::View(_, Selection::With { index, value, .. }) if k == index => {
                    dest.set(value).map_err(|_| Fault::InvalidState)?;
                    None
                }
                Self::View(indexed, Selection::With { .. })
                    if indexed.view.index(indexed.backing.shape, k).is_none() =>
                {
                    // Conversion may have shrunk a length-tracking source.
                    Some(Value::Undefined)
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
                    let mut source = src_type.zero();
                    input.buffers.read(
                        input.host,
                        indexed.backing.id,
                        range,
                        source.bytes_mut(),
                    )?;
                    dest.set(source.decode(ORDER))
                        .map_err(|_| Fault::InvalidState)?;
                    None
                }
                Self::Object(object, _) => Some(item(input, object, k)?),
                Self::List(values) => Some(*values.get(k).ok_or(Fault::InvalidState)?),
            };
            if let Some(value) = primitive {
                encode(
                    input.host,
                    input.budget,
                    input.heap,
                    integers,
                    dest.input(),
                    value,
                )?;
            }
            dest.reorder(ORDER);
            let encoded = dest.bytes();
            if encoded.len() != out.len() {
                return Err(Fault::InvalidState.into());
            }
            out.copy_from_slice(encoded);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Selection {
    Raw,
    Values,
    Reverse,
    With {
        length: Length,
        index: usize,
        value: Numeric,
    },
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

/// The index is relative to the original length. Validate it against
/// live bounds after converting the replacement for the actual element type.
pub fn with<H>(
    state: &mut Views<'_, H>,
    object: ObjectId,
    length: Length,
    index: i64,
    value: Value,
) -> Result<Creation<'static>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let indexed = state.indexed(object)?;
    let element = indexed.view.element();
    let value = state.numeric(element, value)?;
    let position = absolute_index(index, length.get());
    let Some(index) = position.filter(|&i| indexed.view.index(indexed.backing.shape, i).is_some())
    else {
        return Err(Failure::Guest(ErrorKind::Range));
    };
    let prototype = state.heap.intrinsic(default_prototype(element)?)?;
    let layout = Layout { element, prototype };
    let selection = Selection::With {
        length,
        index,
        value,
    };
    Ok(Creation::new(
        state,
        Plan::Elements(layout, Source::View(indexed, selection)),
    )?)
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
        Argument::Length(n) => return Ok(layout.zeros(state, n)?),
        Argument::Object(id) => id,
    };
    let kind = state.heap.kind(object)?;
    if matches!(kind, ObjectKind::ArrayBuffer(_)) {
        let mut input = state.inputs();
        let offset = layout.offset(input.index(call.arg(1))?)?;
        let length = input.optional_index(call.arg(2))?;
        return Ok(layout.alias(state, object, offset, length)?);
    }
    if matches!(kind, ObjectKind::TypedArray { .. }) {
        return layout.copy(state, object);
    }
    let source = elements(state, object, element)?;
    Ok(Creation::new(state, Plan::Elements(layout, source))?)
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
    let source = if method == TypedArrayMethod::Of {
        Source::List(call.args)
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
    Ok(Creation::new(
        state,
        Plan::Elements(Layout { element, prototype }, source),
    )?)
}

fn elements<'a, H>(
    state: &mut Views<'_, H>,
    object: ObjectId,
    element: ElementType,
) -> Result<Source<'a>, Failure<H::Error>>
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
            return Ok(Source::View(indexed, Selection::Values));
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
    Ok(Source::Object(object, length))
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
