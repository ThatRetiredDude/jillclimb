//! Native conversion and checked numeric projections of WebAssembly operands.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::{encode_single, from_int64, low_word, to_int64};
use jillclimb::{
    ExtensionHost, HostArguments, HostResume, NativeCall, NativeResult, ObjectId, OutputError,
    Value as Js,
};
use willclimb::module::{
    Composite, Global, HeapType, Item, Metadata, TableBounds, Type, ValType, View,
};
use willclimb::{
    Binding, EqRef, Error, ExceptionId, Extern, FuncAddr, GlobalAddr, Growth, Host, I31,
    MemoryAddr, Reference, SignatureAddr, Store, TableAddr, TagId, TypeEntry, Value,
};

pub use willclimb_engine::BridgeValue as Decoded;

pub const OPERAND_WORDS: usize = 3;
pub const MODULE_BRAND: Js = Js::Number(5.0);
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const WRAP_EXTERN: i64 = 1;
const PARAMETERS: usize = 0;
const RESULTS: usize = 1;
const SIGNATURE_END: f64 = -1.0;

// Host projections use the low seven bits for the type. Only type queries
// may also include these flags; value operands must carry an unadorned tag.
const NON_NULL: u16 = 0x80;
const MUTABLE_OR_WIDE: u16 = 0x100;
const CONCRETE: u16 = 0x200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Tag,
    Low,
    High,
}

impl TryFrom<usize> for Field {
    type Error = Error;

    fn try_from(index: usize) -> Result<Self, Error> {
        match index {
            0 => Ok(Self::Tag),
            1 => Ok(Self::Low),
            2 => Ok(Self::High),
            _ => Err(Error::Argument),
        }
    }
}

/// Import and export signature commands share the same trailing operands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureSlot {
    Parameter(usize),
    Result(usize),
}

impl SignatureSlot {
    pub fn read(args: &[Js]) -> Result<Self, Error> {
        match at(args, 3)? {
            PARAMETERS => Ok(Self::Parameter(at(args, 4)?)),
            RESULTS => Ok(Self::Result(at(args, 4)?)),
            _ => Err(Error::Argument),
        }
    }
}

/// Keep both vectors in the type index space of the defining module, including on re-export.
pub struct Signature<'a> {
    types: &'a [Type],
    params: &'a [ValType],
    results: &'a [ValType],
}

impl<'a> Signature<'a> {
    pub fn exported<H>(store: &Store<'a, H>, addr: SignatureAddr) -> Result<Self, Error>
    where
        H: Host,
    {
        let willclimb_engine::BridgeSignature {
            types,
            params,
            results,
        } = willclimb_engine::bridge_signature(store, addr)?;
        Ok(Self {
            types,
            params,
            results,
        })
    }

    pub fn imported(module: &Metadata<'a>, import: usize) -> Result<Self, Error> {
        let view = module.view();
        let item = view.imports.get(import).ok_or(Error::Argument)?.item;
        let t = match item {
            Item::Func(i) => view.funcs.get(index(i)?).ok_or(Error::InvalidState)?.ty(),
            Item::Tag(i) => *view.tags.get(index(i)?).ok_or(Error::InvalidState)?,
            Item::Table(_) | Item::Global(_) | Item::Memory(_) => return Err(Error::Argument),
        };
        let (params, results) = view.signature(t)?;
        Ok(Self {
            types: view.types,
            params,
            results,
        })
    }

    pub const fn parameters(&self) -> NativeTypes<'a> {
        NativeTypes {
            types: self.types,
            values: self.params,
        }
    }

    pub const fn results(&self) -> NativeTypes<'a> {
        NativeTypes {
            types: self.types,
            values: self.results,
        }
    }

    pub fn encode(&self, slot: SignatureSlot) -> Result<f64, Error> {
        let value = match slot {
            SignatureSlot::Parameter(i) => self.params.get(i),
            SignatureSlot::Result(i) => self.results.get(i),
        };
        value.map_or_else(
            || Ok(SIGNATURE_END),
            |t| type_code(self.types, *t).map(f64::from),
        )
    }
}

/// Resolve the whole vector in its defining module even through re-exports.
pub struct NativeTypes<'a> {
    types: &'a [Type],
    values: &'a [ValType],
}

impl NativeTypes<'_> {
    pub const fn arity(&self) -> usize {
        self.values.len()
    }

    pub fn at(&self, i: usize) -> Result<NativeType, Error> {
        let value = *self.values.get(i).ok_or(Error::Argument)?;
        type_code(self.types, value).map(NativeType)
    }
}

// These codes are private to the JS bridge. They follow the binary type
// encodings but also distinguish host references and null values.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Tag(pub u16);

impl Tag {
    pub const I32: Self = Self(0x7f);
    pub const I64: Self = Self(0x7e);
    pub const F32: Self = Self(0x7d);
    pub const F64: Self = Self(0x7c);
    pub const V128: Self = Self(0x7b);
    pub const NO_EXN: Self = Self(0x74);
    pub const NO_FUNC: Self = Self(0x73);
    pub const NO_EXTERN: Self = Self(0x72);
    pub const NULL: Self = Self(0x71);
    pub const FUNC: Self = Self(0x70);
    pub const EXTERN: Self = Self(0x6f);
    pub const ANY: Self = Self(0x6e);
    pub const EQ: Self = Self(0x6d);
    pub const I31: Self = Self(0x6c);
    pub const STRUCT: Self = Self(0x6b);
    pub const ARRAY: Self = Self(0x6a);
    pub const EXN: Self = Self(0x69);
}

/// Native coercion needs the heap kind and nullability, never metadata
/// flags such as table width, global mutability or a concrete type index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeType(u16);

impl NativeType {
    pub const EXTERN: Self = Self(Tag::EXTERN.0);

    /// Standalone constructors use a single unqualified binary type code.
    pub fn constructor(code: u8) -> Result<Self, Error> {
        let tag = Tag(u16::from(code));
        match tag {
            Tag::I32 | Tag::I64 | Tag::F32 | Tag::F64 | Tag::FUNC | Tag::EXTERN => Ok(Self(tag.0)),
            _ => Err(Error::Argument),
        }
    }

    pub const fn exposed(self) -> Result<Tag, Error> {
        let tag = Tag(self.0 & !(NON_NULL | CONCRETE));
        if matches!(tag, Tag::V128 | Tag::EXN | Tag::NO_EXN) {
            Err(Error::Argument)
        } else {
            Ok(tag)
        }
    }

    pub const fn concrete(self) -> bool {
        self.0 & CONCRETE != 0
    }

    pub const fn non_null(self) -> bool {
        self.0 & NON_NULL != 0
    }
}

/// Tag descriptors also permit v128, even though JS cannot supply its payload.
#[derive(Clone, Copy)]
pub struct TagParameter(u8);

impl TagParameter {
    pub fn parse(code: u8) -> Result<Self, Error> {
        if Tag(u16::from(code)) != Tag::V128 {
            NativeType::constructor(code)?;
        }
        Ok(Self(code))
    }

    pub const fn code(self) -> u8 {
        self.0
    }
}

/// Addresses must round trip through an ECMAScript safe integer.
pub fn number(id: usize) -> Result<f64, Error> {
    let n = i64::try_from(id).map_err(|_| Error::Overflow)?;
    if n.unsigned_abs() > MAX_SAFE_INTEGER {
        return Err(Error::Overflow);
    }
    Ok(from_int64(n))
}
pub fn integer(arg: &Js) -> Result<i64, Error> {
    let Js::Number(n) = *arg else {
        return Err(Error::Argument);
    };
    let i = to_int64(n);
    if i.unsigned_abs() > MAX_SAFE_INTEGER
        || from_int64(i).to_bits() != n.to_bits() && n.to_bits() != (-0.0_f64).to_bits()
    {
        return Err(Error::Argument);
    }
    Ok(i)
}
pub fn at(args: &[Js], i: usize) -> Result<usize, Error> {
    usize::try_from(integer(args.get(i).ok_or(Error::Argument)?)?).map_err(|_| Error::Argument)
}
pub fn index(i: u32) -> Result<usize, Error> {
    usize::try_from(i).map_err(|_| Error::Overflow)
}

pub fn address(ext: Extern) -> Result<f64, Error> {
    match ext {
        Extern::Func(FuncAddr(i))
        | Extern::Global(GlobalAddr(i))
        | Extern::Memory(MemoryAddr(i))
        | Extern::Table(TableAddr(i))
        | Extern::Tag(TagId(i)) => number(i),
    }
}

pub fn bind(item: Item, arg: &Js) -> Option<Binding> {
    let i = integer(arg).ok()?;
    if i < 0 && matches!(item, Item::Func(_)) {
        return Some(Binding::Host(u32::try_from(i.unsigned_abs()).ok()?));
    }
    let i = usize::try_from(i).ok()?;
    Some(Binding::Store(match item {
        Item::Func(_) => Extern::Func(FuncAddr(i)),
        Item::Global(_) => Extern::Global(GlobalAddr(i)),
        Item::Table(_) => Extern::Table(TableAddr(i)),
        Item::Memory(_) => Extern::Memory(MemoryAddr(i)),
        Item::Tag(_) => Extern::Tag(TagId(i)),
    }))
}

pub fn global_type<H>(store: &Store<'_, H>, addr: willclimb::GlobalEntry) -> Result<f64, Error>
where
    H: Host,
{
    let (global, ty) = native_global(store, addr)?;
    Ok(project(ty, global.mutable()))
}

pub fn table_type<H>(store: &Store<'_, H>, addr: willclimb::TableEntry) -> Result<f64, Error>
where
    H: Host,
{
    let (bounds, ty) = native_table(store, addr)?;
    Ok(project(ty, bounds.wide()))
}

pub fn import_type(module: &Metadata<'_>, import: usize) -> Result<f64, Error> {
    let view = module.view();
    let Item::Global(i) = view.imports.get(import).ok_or(Error::Argument)?.item else {
        return Err(Error::Argument);
    };
    let (global, ty) = declared_global(view, i)?;
    Ok(project(ty, global.mutable()))
}

/// Only the numeric host projection combines width or mutability with type metadata.
fn project(ty: NativeType, context: bool) -> f64 {
    let context = if context { MUTABLE_OR_WIDE } else { 0 };
    f64::from(ty.0 | context)
}

/// Read the declaration in the type space of the importing module.
pub fn declared_global(view: &View<'_>, i: u32) -> Result<(Global, NativeType), Error> {
    let global = *view.globals.get(index(i)?).ok_or(Error::InvalidState)?;
    let ty = NativeType(type_code(view.types, global.ty())?);
    Ok((global, ty))
}

/// A re-export keeps its defining module's type indices.
pub fn native_global<H>(
    store: &Store<'_, H>,
    addr: willclimb::GlobalEntry,
) -> Result<(Global, NativeType), Error>
where
    H: Host,
{
    let global = store.global_type(addr)?;
    let types = store.owner(TypeEntry::Global(addr))?.types;
    let ty = NativeType(type_code(types, global.ty())?);
    Ok((global, ty))
}

pub fn native_table<H>(
    store: &Store<'_, H>,
    addr: willclimb::TableEntry,
) -> Result<(TableBounds, NativeType), Error>
where
    H: Host,
{
    let (elem, bounds, _) = store.table_type(addr)?;
    let types = store.owner(TypeEntry::Table(addr))?.types;
    let ty = NativeType(type_code(types, ValType::Ref(elem))?);
    Ok((bounds, ty))
}

fn type_code(types: &[Type], value: ValType) -> Result<u16, Error> {
    let mut flags = 0;
    let tag = match value {
        ValType::I32 => Tag::I32,
        ValType::I64 => Tag::I64,
        ValType::F32 => Tag::F32,
        ValType::F64 => Tag::F64,
        ValType::V128 => Tag::V128,
        ValType::Ref(r) => {
            if !r.nullable {
                flags |= NON_NULL;
            }
            match r.heap {
                HeapType::Func => Tag::FUNC,
                HeapType::Extern => Tag::EXTERN,
                HeapType::Any => Tag::ANY,
                HeapType::Eq => Tag::EQ,
                HeapType::I31 => Tag::I31,
                HeapType::Struct => Tag::STRUCT,
                HeapType::Array => Tag::ARRAY,
                HeapType::Exn => Tag::EXN,
                HeapType::None => Tag::NULL,
                HeapType::NoExtern => Tag::NO_EXTERN,
                HeapType::NoFunc => Tag::NO_FUNC,
                HeapType::NoExn => Tag::NO_EXN,
                HeapType::Type(i) => {
                    flags |= CONCRETE;
                    match types.get(index(i)?).ok_or(Error::InvalidState)?.kind {
                        Composite::Func { .. } => Tag::FUNC,
                        Composite::Array(_) => Tag::ARRAY,
                        Composite::Struct(_) => Tag::STRUCT,
                    }
                }
            }
        }
    };
    Ok(tag.0 | flags)
}

/// Decode a complete host projection without creating a wrapper.
pub fn unpack(args: &[Js]) -> Result<Decoded, Error> {
    let [code, low, high]: &[Js; OPERAND_WORDS] = args.try_into().map_err(|_| Error::Argument)?;
    let Js::Number(n) = *low else {
        return Err(Error::Argument);
    };
    let word = |v| u32::try_from(integer(v)?).map_err(|_| Error::Argument);
    let addr = || usize::try_from(integer(low)?).map_err(|_| Error::Argument);
    let gc = |reference| {
        if integer(high)? == WRAP_EXTERN {
            Ok(Decoded::Wrap(reference))
        } else {
            Ok(Decoded::Value(Value::Ref(Reference::Eq(reference))))
        }
    };
    let tag = Tag(u16::try_from(integer(code)?).map_err(|_| Error::Argument)?);
    let value = match tag {
        Tag::I32 => Value::I32(i32::try_from(integer(low)?).map_err(|_| Error::Argument)?),
        Tag::I64 => Value::I64(
            ((u64::from(word(high)?) << u32::BITS) | u64::from(word(low)?)).cast_signed(),
        ),
        Tag::F32 => Value::F32(encode_single(n)),
        Tag::F64 => Value::F64(n.to_bits()),
        Tag::NULL => Value::Ref(Reference::Null),
        Tag::FUNC => Value::Ref(Reference::Func(FuncAddr(addr()?))),
        Tag::EXTERN => Value::Ref(Reference::Extern(word(low)?)),
        Tag::ANY => Value::Ref(Reference::Host(word(low)?)),
        Tag::I31 => return gc(EqRef::I31(I31::from_i32(word(low)?.cast_signed()))),
        Tag::STRUCT => return gc(EqRef::Struct(addr()?)),
        Tag::ARRAY => return gc(EqRef::Array(addr()?)),
        Tag::EXN => Value::Ref(Reference::Exn(ExceptionId(addr()?))),
        _ => return Err(Error::Argument),
    };
    Ok(Decoded::Value(value))
}

pub fn pack<H>(store: &Store<'_, H>, v: Value, field: Field) -> Result<f64, Error>
where
    H: Host,
{
    let (tag, low) = match v {
        Value::I32(n) => (Tag::I32, f64::from(n)),
        Value::I64(n) => {
            if field == Field::High {
                return Ok(f64::from(low_word(n.cast_unsigned() >> u32::BITS)));
            }
            (Tag::I64, f64::from(low_word(n.cast_unsigned())))
        }
        Value::F32(bits) => (Tag::F32, f64::from(f32::from_bits(bits))),
        Value::F64(bits) => (Tag::F64, f64::from_bits(bits)),
        Value::V128(_) => (Tag::V128, 0.0),
        Value::Ref(r) => match r {
            Reference::Null => (Tag::NULL, 0.0),
            Reference::Func(FuncAddr(i)) => (Tag::FUNC, number(i)?),
            Reference::Extern(i) => (Tag::EXTERN, f64::from(i)),
            Reference::Host(i) => (Tag::ANY, f64::from(i)),
            Reference::Eq(r) => pack_eq(r)?,
            Reference::Exn(ExceptionId(i)) => (Tag::EXN, number(i)?),
            Reference::InternalExtern(i) => pack_eq(willclimb_engine::bridge_unwrap(store, i)?)?,
        },
    };
    Ok(match field {
        Field::Tag => f64::from(tag.0),
        Field::Low => low,
        Field::High => 0.0,
    })
}

fn pack_eq(r: EqRef) -> Result<(Tag, f64), Error> {
    Ok(match r {
        EqRef::I31(i) => (Tag::I31, f64::from(i.unsigned())),
        EqRef::Struct(i) => (Tag::STRUCT, number(i)?),
        EqRef::Array(i) => (Tag::ARRAY, number(i)?),
    })
}

/// Convert successful unsigned sizes without interpreting a Wasm sentinel.
pub fn grown(result: Growth) -> Result<Option<f64>, Error> {
    match result {
        Growth::Previous(n) => number(n).map(Some),
        Growth::Refused => Ok(None),
    }
}

pub async fn operand<H>(store: &mut Store<'_, H>, args: &[Js]) -> Result<Value, Error>
where
    H: Host,
{
    match unpack(args)? {
        Decoded::Value(value) => Ok(value),
        Decoded::Wrap(reference) => Ok(Value::Ref(Reference::InternalExtern(
            willclimb_engine::bridge_wrap(store, reference).await?,
        ))),
    }
}

pub fn arg<J>(call: &NativeCall<'_, J>, index: usize) -> Js
where
    J: ExtensionHost,
{
    call.arguments()
        .get(index)
        .copied()
        .unwrap_or(Js::Undefined)
}

pub const fn object(value: Js) -> Result<ObjectId, OutputError> {
    if let Js::Object(id) = value {
        Ok(id)
    } else {
        Err(OutputError)
    }
}

/// Only for private records and immutable constructor properties.
pub async fn field<J>(
    call: &mut NativeCall<'_, J>,
    context: ObjectId,
    name: &str,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    object(call.own_data(context, name).await?)
}

/// Resume the current method after a call to a captured intrinsic.
pub async fn invoke<J>(
    call: &mut NativeCall<'_, J>,
    context: ObjectId,
    name: &str,
    args: HostArguments,
    step: u32,
    state: Js,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    Ok(NativeResult::Call {
        callee: field(call, context, name).await?,
        receiver: Js::Undefined,
        new_target: None,
        args,
        resume: HostResume { step, state },
    })
}

/// The VM retains the first host output fault and propagates it in
/// preference to this store error.
pub const fn output_fault(_: OutputError) -> Error {
    Error::InvalidState
}

/// Private weak keys follow compacted objects without keeping dead wrappers alive.
pub async fn brand<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    input: Js,
) -> Result<Js, OutputError>
where
    J: ExtensionHost,
{
    let Js::Object(id) = input else {
        return Ok(Js::Undefined);
    };
    let slots = field(call, ctx, "slots").await?;
    call.map_get(slots, Js::Object(id))
}
