//! The private JS trampoline passes one tag and two exact numeric words per operand.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::{SINGLE, from_int64, low_word, to_int64};
use jillclimb::Value as Js;
use willclimb::module::{Composite, HeapType, Item, ValType, View};
use willclimb::{Error, Extern, Reference, Value};

pub const OPERAND_WORDS: usize = 3;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const I31_PAYLOAD: u32 = 0x7fff_ffff;
const WRAP_EXTERN: i64 = 1;
const PARAMETERS: usize = 0;
const SIGNATURE_END: f64 = -1.0;
const GROWTH_FAILED: i64 = -1;

// The JS bootstrap uses the low seven bits for the type. Only type queries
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

/// The same bit conveys mutability for globals and address width for tables.
#[derive(Clone, Copy)]
pub enum TypeUse {
    Signature,
    Global { mutable: bool },
    Table { wide: bool },
}

/// Only reference operands may request an external wrapper.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decoded {
    Value(Value),
    Wrap(Reference),
}

// These codes are private to the JS bridge. They follow the binary type
// encodings but also distinguish host references and null values.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Tag(u16);

impl Tag {
    const I32: Self = Self(0x7f);
    const I64: Self = Self(0x7e);
    const F32: Self = Self(0x7d);
    const F64: Self = Self(0x7c);
    const V128: Self = Self(0x7b);
    const NO_EXN: Self = Self(0x74);
    const NO_FUNC: Self = Self(0x73);
    const NO_EXTERN: Self = Self(0x72);
    const NULL: Self = Self(0x71);
    const FUNC: Self = Self(0x70);
    const EXTERN: Self = Self(0x6f);
    const ANY: Self = Self(0x6e);
    const EQ: Self = Self(0x6d);
    const I31: Self = Self(0x6c);
    const STRUCT: Self = Self(0x6b);
    const ARRAY: Self = Self(0x6a);
    const EXN: Self = Self(0x69);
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
        Extern::Func(i)
        | Extern::Global(i)
        | Extern::Memory(i)
        | Extern::Table(i)
        | Extern::Tag(i) => number(i),
        Extern::Host(_) => Err(Error::InvalidState),
    }
}

pub fn bind(item: Item, arg: &Js) -> Option<Extern> {
    let i = integer(arg).ok()?;
    if i < 0 && matches!(item, Item::Func(_)) {
        return Some(Extern::Host(u32::try_from(i.unsigned_abs()).ok()?));
    }
    let i = usize::try_from(i).ok()?;
    Some(match item {
        Item::Func(_) => Extern::Func(i),
        Item::Global(_) => Extern::Global(i),
        Item::Table(_) => Extern::Table(i),
        Item::Memory(_) => Extern::Memory(i),
        Item::Tag(_) => Extern::Tag(i),
    })
}

pub fn ty(view: View<'_>, value: ValType, usage: TypeUse) -> Result<f64, Error> {
    let mut flags = match usage {
        TypeUse::Global { mutable: true } | TypeUse::Table { wide: true } => MUTABLE_OR_WIDE,
        TypeUse::Signature
        | TypeUse::Global { mutable: false }
        | TypeUse::Table { wide: false } => 0,
    };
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
                    match view.types.get(index(i)?).ok_or(Error::InvalidState)?.kind {
                        Composite::Func { .. } => Tag::FUNC,
                        Composite::Array(_) => Tag::ARRAY,
                        Composite::Struct(_) => Tag::STRUCT,
                    }
                }
            }
        }
    };
    Ok(f64::from(tag.0 | flags))
}

pub fn signature(
    view: View<'_>,
    (params, results): (&[ValType], &[ValType]),
    side: usize,
    j: usize,
) -> Result<f64, Error> {
    let types = if side == PARAMETERS { params } else { results };
    types
        .get(j)
        .map_or_else(|| Ok(SIGNATURE_END), |t| ty(view, *t, TypeUse::Signature))
}

/// The JS layer performs coercions before it calls the native service.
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
            Ok(Decoded::Value(Value::Ref(reference)))
        }
    };
    let tag = Tag(u16::try_from(integer(code)?).map_err(|_| Error::Argument)?);
    let value = match tag {
        Tag::I32 => Value::I32(i32::try_from(integer(low)?).map_err(|_| Error::Argument)?),
        Tag::I64 => Value::I64(
            ((u64::from(word(high)?) << u32::BITS) | u64::from(word(low)?)).cast_signed(),
        ),
        Tag::F32 => Value::F32(SINGLE.encode(n)),
        Tag::F64 => Value::F64(n.to_bits()),
        Tag::NULL => Value::Ref(Reference::Null),
        Tag::FUNC => Value::Ref(Reference::Func(addr()?)),
        Tag::EXTERN => Value::Ref(Reference::Extern(word(low)?)),
        Tag::ANY => Value::Ref(Reference::Host(word(low)?)),
        Tag::I31 => return gc(Reference::I31(word(low)? & I31_PAYLOAD)),
        Tag::STRUCT => return gc(Reference::Struct(addr()?)),
        Tag::ARRAY => return gc(Reference::Array(addr()?)),
        Tag::EXN => Value::Ref(Reference::Exn(addr()?)),
        _ => return Err(Error::Argument),
    };
    Ok(Decoded::Value(value))
}

pub fn pack(v: Value, field: Field) -> Result<f64, Error> {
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
            Reference::Func(i) => (Tag::FUNC, number(i)?),
            Reference::Extern(i) => (Tag::EXTERN, f64::from(i)),
            Reference::Host(i) => (Tag::ANY, f64::from(i)),
            Reference::I31(i) => (Tag::I31, f64::from(i)),
            Reference::Struct(i) => (Tag::STRUCT, number(i)?),
            Reference::Array(i) => (Tag::ARRAY, number(i)?),
            Reference::Exn(i) => (Tag::EXN, number(i)?),
            Reference::InternalExtern(_) => return Err(Error::InvalidState),
        },
    };
    Ok(match field {
        Field::Tag => f64::from(tag.0),
        Field::Low => low,
        Field::High => 0.0,
    })
}

/// Both growth operations return an all-ones index on failure. Keep this
/// sentinel distinct from the JS service's numeric status codes.
pub fn grown(v: Value) -> Result<Option<f64>, Error> {
    if let Value::I32(i) = v {
        return Ok((i64::from(i) != GROWTH_FAILED).then_some(f64::from(i.cast_unsigned())));
    }
    let n = v.i64()?;
    if n == GROWTH_FAILED {
        return Ok(None);
    }
    number(usize::try_from(n).map_err(|_| Error::Overflow)?).map(Some)
}
