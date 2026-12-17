//! The private JS trampoline passes one tag and two exact numeric words per operand.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::{SINGLE, from_int64, low_word, to_int64};
use jillclimb::Value as Js;
use willclimb::module::{Composite, HeapType, Item, ValType, View};
use willclimb::{Error, Extern, Reference, Value};

/// Addresses must round trip through an ECMAScript safe integer.
pub fn number(id: usize) -> Result<f64, Error> {
    let n = i64::try_from(id).map_err(|_| Error::Overflow)?;
    if n > 9_007_199_254_740_991 {
        return Err(Error::Overflow);
    }
    Ok(from_int64(n))
}
pub fn integer(arg: &Js) -> Result<i64, Error> {
    let Js::Number(n) = *arg else {
        return Err(Error::Argument);
    };
    let i = to_int64(n);
    if i.unsigned_abs() > 9_007_199_254_740_991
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

/// Low seven bits follow the binary value-type encoding. High bits convey
/// non-nullability, the mutable or 64-bit flag, and whether an adapter
/// needs the defining module to check a concrete reference.
pub fn ty(view: View<'_>, value: ValType, flag: bool) -> Result<f64, Error> {
    let code: u16 = match value {
        ValType::I32 => 127,
        ValType::I64 => 126,
        ValType::F32 => 125,
        ValType::F64 => 124,
        ValType::V128 => 123,
        ValType::Ref(r) => {
            let base = match r.heap {
                HeapType::Func => 112,
                HeapType::Extern => 111,
                HeapType::Any => 110,
                HeapType::Eq => 109,
                HeapType::I31 => 108,
                HeapType::Struct => 107,
                HeapType::Array => 106,
                HeapType::Exn => 105,
                HeapType::None => 113,
                HeapType::NoExtern => 114,
                HeapType::NoFunc => 115,
                HeapType::NoExn => 116,
                HeapType::Type(i) => {
                    let kind = match view.types.get(index(i)?).ok_or(Error::InvalidState)?.kind {
                        Composite::Func { .. } => 112,
                        Composite::Array(_) => 106,
                        Composite::Struct(_) => 107,
                    };
                    kind | 512
                }
            };
            base | if r.nullable { 0 } else { 128 }
        }
    };
    Ok(f64::from(code | if flag { 256 } else { 0 }))
}
pub fn signature(
    view: View<'_>,
    (params, results): (&[ValType], &[ValType]),
    side: usize,
    j: usize,
) -> Result<f64, Error> {
    let types = if side == 0 { params } else { results };
    types
        .get(j)
        .map_or_else(|| Ok(-1.0), |t| ty(view, *t, false))
}

/// The JS layer performs coercions before it calls the native service.
pub fn unpack(args: &[Js]) -> Result<(Value, bool), Error> {
    let [code, low, high] = args else {
        return Err(Error::Argument);
    };
    let Js::Number(n) = *low else {
        return Err(Error::Argument);
    };
    let word = |v| u32::try_from(integer(v)?).map_err(|_| Error::Argument);
    let addr = || usize::try_from(integer(low)?).map_err(|_| Error::Argument);
    let code = integer(code)?;
    let v = match code {
        127 => Value::I32(i32::try_from(integer(low)?).map_err(|_| Error::Argument)?),
        126 => Value::I64(((u64::from(word(high)?) << 32) | u64::from(word(low)?)).cast_signed()),
        125 => Value::F32(SINGLE.encode(n)),
        124 => Value::F64(n.to_bits()),
        113 => Value::Ref(Reference::Null),
        112 => Value::Ref(Reference::Func(addr()?)),
        111 => Value::Ref(Reference::Extern(word(low)?)),
        110 => Value::Ref(Reference::Host(word(low)?)),
        108 => Value::Ref(Reference::I31(word(low)? & 0x7fff_ffff)),
        107 => Value::Ref(Reference::Struct(addr()?)),
        106 => Value::Ref(Reference::Array(addr()?)),
        105 => Value::Ref(Reference::Exn(addr()?)),
        _ => return Err(Error::Argument),
    };
    Ok((v, matches!(code, 106..=108) && integer(high)? == 1))
}

pub fn pack(v: Value, field: usize) -> Result<f64, Error> {
    let (code, low) = match v {
        Value::I32(n) => (127, f64::from(n)),
        Value::I64(n) => {
            if field == 2 {
                return Ok(f64::from(low_word(n.cast_unsigned() >> 32)));
            }
            (126, f64::from(low_word(n.cast_unsigned())))
        }
        Value::F32(bits) => (125, f64::from(f32::from_bits(bits))),
        Value::F64(bits) => (124, f64::from_bits(bits)),
        Value::V128(_) => (123, 0.0),
        Value::Ref(r) => match r {
            Reference::Null => (113, 0.0),
            Reference::Func(i) => (112, number(i)?),
            Reference::Extern(i) => (111, f64::from(i)),
            Reference::Host(i) => (110, f64::from(i)),
            Reference::I31(i) => (108, f64::from(i)),
            Reference::Struct(i) => (107, number(i)?),
            Reference::Array(i) => (106, number(i)?),
            Reference::Exn(i) => (105, number(i)?),
            Reference::InternalExtern(_) => return Err(Error::InvalidState),
        },
    };
    match field {
        0 => Ok(f64::from(code)),
        1 => Ok(low),
        2 => Ok(0.0),
        _ => Err(Error::Argument),
    }
}

pub fn grown(v: Value) -> Result<f64, Error> {
    if let Value::I32(i) = v {
        if i == -1 {
            return Ok(-5.0);
        }
        return Ok(f64::from(i.cast_unsigned()));
    }
    let n = v.i64()?;
    if n == -1 {
        return Ok(-5.0);
    }
    number(usize::try_from(n).map_err(|_| Error::Overflow)?)
}
