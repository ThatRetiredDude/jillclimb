//! Reflect the validated binary without reparsing executable code.
#![no_std]
#![forbid(unsafe_code)]

use extension_operands::{at, index, number, signature, ty};
use jillclimb_interpreter::Value as Js;
use willclimb_interpreter::Error;
use willclimb_interpreter::module::{
    Composite, HeapType, Item, Packed, Reader, Type, ValType, View,
};

pub enum Reply<'a> {
    Number(f64),
    Copy { to: usize, bytes: &'a [u8] },
}

struct Custom<'a> {
    name: &'a [u8],
    payload: &'a [u8],
    count: usize,
}

pub fn query<'a>(view: View<'a>, op: usize, args: &[Js]) -> Result<Reply<'a>, Error> {
    let import = |i: usize| view.imports.get(i).ok_or(Error::Argument);
    let export = |i: usize| view.exports.get(i).ok_or(Error::Argument);
    let idx = || at(args, 2);
    let n = match op {
        2 => number(view.imports.len())?,
        3 => number(view.exports.len())?,
        4 => kind(import(idx()?)?.item),
        5 => kind(export(idx()?)?.item),
        6 => {
            let i = at(args, 3)?;
            let bytes = match idx()? {
                0 => import(i)?.module.slice(view.bytes)?,
                1 => import(i)?.name.slice(view.bytes)?,
                2 => export(i)?.name.slice(view.bytes)?,
                3 => custom(view.bytes, i)?.name,
                _ => return Err(Error::Argument),
            };
            if matches!(args.get(4), Some(Js::Object(_))) {
                return Ok(Reply::Copy { to: 4, bytes });
            }
            number(bytes.len())?
        }
        7 => number(custom(view.bytes, usize::MAX)?.count)?,
        8 => number(custom(view.bytes, idx()?)?.payload.len())?,
        9 => {
            return Ok(Reply::Copy {
                to: 3,
                bytes: custom(view.bytes, idx()?)?.payload,
            });
        }
        41 => {
            let Item::Func(i) = import(idx()?)?.item else {
                return Err(Error::Argument);
            };
            f64::from(u8::from(builtin(
                &view,
                view.funcs.get(index(i)?).ok_or(Error::Argument)?.ty,
            )?))
        }
        10 => {
            let Item::Global(i) = import(idx()?)?.item else {
                return Err(Error::Argument);
            };
            let g = view.globals.get(index(i)?).ok_or(Error::InvalidState)?;
            ty(view, g.ty, g.mutable)?
        }
        11 => {
            let item = import(idx()?)?.item;
            let t = match item {
                Item::Func(i) => view.funcs.get(index(i)?).ok_or(Error::InvalidState)?.ty,
                Item::Tag(i) => *view.tags.get(index(i)?).ok_or(Error::InvalidState)?,
                Item::Table(_) | Item::Global(_) | Item::Memory(_) => return Err(Error::Argument),
            };
            signature(view, view.signature(t)?, at(args, 3)?, at(args, 4)?)?
        }
        _ => return Err(Error::Argument),
    };
    Ok(Reply::Number(n))
}

const fn kind(item: Item) -> f64 {
    match item {
        Item::Func(_) => 0.0,
        Item::Table(_) => 1.0,
        Item::Memory(_) => 2.0,
        Item::Global(_) => 3.0,
        Item::Tag(_) => 4.0,
    }
}

/// The core interpreter deliberately ignores custom sections. Walk
/// section lengths only, preserving duplicates and original order.
fn custom(bytes: &[u8], target: usize) -> Result<Custom<'_>, Error> {
    let mut r = Reader::new(bytes, 8);
    let mut count = 0_usize;
    while !r.done() {
        let id = r.byte()?;
        let mut section = r.section()?;
        if id == 0 {
            if target == count {
                let name = section.string()?.slice(bytes)?;
                let payload = section
                    .bytes
                    .get(section.pos..)
                    .ok_or(Error::InvalidState)?;
                return Ok(Custom {
                    name,
                    payload,
                    count,
                });
            }
            count = count.checked_add(1).ok_or(Error::Overflow)?;
        }
    }
    if target != usize::MAX {
        return Err(Error::Argument);
    }
    Ok(Custom {
        name: &[],
        payload: &[],
        count,
    })
}

/// A string builtin is a simple function type. Its character buffers
/// use the canonical recursive type (array (mut i16)).
fn builtin(view: &View<'_>, id: u32) -> Result<bool, Error> {
    let simple = |t: &Type| t.final_ && t.group.len == 1 && t.supertype.is_none();
    let get = |id| view.types.get(index(id)?).ok_or(Error::InvalidState);
    if !simple(get(id)?) {
        return Ok(false);
    }
    let (params, results) = view.signature(id)?;
    for t in params.iter().chain(results) {
        if let ValType::Ref(r) = t {
            if r.heap == HeapType::Array {
                return Ok(false);
            }
            if let HeapType::Type(i) = r.heap {
                let t = get(i)?;
                if !simple(t)
                    || !matches!(t.kind,Composite::Array(f) if f.mutable && f.ty==Packed::I16)
                {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}
