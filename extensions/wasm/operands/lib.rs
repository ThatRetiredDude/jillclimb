//! Guest arguments, private callback records and Wasm values.
//! Wasm values stay typed across the language boundary.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::{from_int64, to_int64};
use jillclimb::{
    ExtensionHost, HostArguments, HostCall, HostResult, HostResume, ObjectId, OutputError,
    Value as Js,
};
use willclimb::module::{Composite, HeapType, ValType, View};
use willclimb::{Error, Reference, Value};

pub const MODULE_BRAND: Js = Js::Number(5.0);
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const GROWTH_FAILED: i64 = -1;

pub const NON_NULL: u16 = 0x80;
/// Only reference operands may request an external wrapper.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decoded {
    Value(Value),
    Wrap(Reference),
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

pub fn ty(view: View<'_>, value: ValType) -> Result<u16, Error> {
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
                    match view.types.get(index(i)?).ok_or(Error::InvalidState)?.kind {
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

/// Both growth operations return an all-ones index on failure.
pub fn grown(v: Value) -> Result<Option<usize>, Error> {
    let index = if let Value::I32(i) = v {
        if i64::from(i) == GROWTH_FAILED {
            return Ok(None);
        }
        u64::from(i.cast_unsigned())
    } else {
        let n = v.i64()?;
        if n == GROWTH_FAILED {
            return Ok(None);
        }
        n.cast_unsigned()
    };
    usize::try_from(index)
        .map(Some)
        .map_err(|_| Error::Overflow)
}

pub fn arg<J>(call: &HostCall<'_, J>, index: usize) -> Js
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
    call: &mut HostCall<'_, J>,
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
    call: &mut HostCall<'_, J>,
    context: ObjectId,
    name: &str,
    args: HostArguments,
    step: u32,
    state: Js,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    Ok(HostResult::Call {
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
    call: &mut HostCall<'_, J>,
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
