//! Reflect the validated binary without reparsing executable code.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::Value as Js;
use jillclimb_extension_operands::{TypeUse, at, index, number, signature, ty};
use willclimb::Error;
use willclimb::module::{
    Composite, HeapType, Import, Item, Packed, Reader, RefType, Type, ValType, View,
};

const FUNC: u8 = 0;
const TABLE: u8 = 1;
const MEMORY: u8 = 2;
const GLOBAL: u8 = 3;
pub const TAG: u8 = 4;

const IMPORT_MODULE: usize = 0;
const IMPORT_NAME: usize = 1;
const EXPORT_NAME: usize = 2;
const CUSTOM_NAME: usize = 3;
const MODULE_HEADER_BYTES: usize = 8;
const CUSTOM_SECTION: u8 = 0;

#[derive(Clone, Copy)]
pub enum Query {
    ImportCount,
    ExportCount,
    ImportKind,
    ExportKind,
    Name,
    CustomCount,
    CustomLength,
    CustomCopy,
    ImportType,
    ImportSignature,
}

impl Query {
    /// The interpreter doesn't index custom sections. Charge the walk
    /// before inspecting any section, even for a missing index.
    pub fn scans_binary(self, args: &[Js]) -> Result<bool, Error> {
        Ok(match self {
            Self::CustomCount | Self::CustomLength | Self::CustomCopy => true,
            Self::Name => at(args, 2)? == CUSTOM_NAME,
            Self::ImportCount
            | Self::ExportCount
            | Self::ImportKind
            | Self::ExportKind
            | Self::ImportType
            | Self::ImportSignature => false,
        })
    }
}

pub enum Reply<'a> {
    Number(f64),
    Copy { to: usize, bytes: &'a [u8] },
}

struct Custom<'a> {
    name: &'a [u8],
    payload: &'a [u8],
    count: usize,
}

pub fn query<'a>(view: View<'a>, op: Query, args: &[Js]) -> Result<Reply<'a>, Error> {
    let import = |i: usize| view.imports.get(i).ok_or(Error::Argument);
    let export = |i: usize| view.exports.get(i).ok_or(Error::Argument);
    let idx = || at(args, 2);
    let n = match op {
        Query::ImportCount => number(view.imports.len())?,
        Query::ExportCount => number(view.exports.len())?,
        Query::ImportKind => kind(import(idx()?)?.item),
        Query::ExportKind => kind(export(idx()?)?.item),
        Query::Name => {
            let i = at(args, 3)?;
            let bytes = match idx()? {
                IMPORT_MODULE => import(i)?.module.slice(view.bytes)?,
                IMPORT_NAME => import(i)?.name.slice(view.bytes)?,
                EXPORT_NAME => export(i)?.name.slice(view.bytes)?,
                CUSTOM_NAME => custom(view.bytes, Some(i))?.name,
                _ => return Err(Error::Argument),
            };
            if matches!(args.get(4), Some(Js::Object(_))) {
                return Ok(Reply::Copy { to: 4, bytes });
            }
            number(bytes.len())?
        }
        Query::CustomCount => number(custom(view.bytes, None)?.count)?,
        Query::CustomLength => number(custom(view.bytes, Some(idx()?))?.payload.len())?,
        Query::CustomCopy => {
            return Ok(Reply::Copy {
                to: 3,
                bytes: custom(view.bytes, Some(idx()?))?.payload,
            });
        }
        Query::ImportType => {
            let Item::Global(i) = import(idx()?)?.item else {
                return Err(Error::Argument);
            };
            let g = view.globals.get(index(i)?).ok_or(Error::InvalidState)?;
            ty(view, g.ty, TypeUse::Global { mutable: g.mutable })?
        }
        Query::ImportSignature => {
            let item = import(idx()?)?.item;
            let t = match item {
                Item::Func(i) => view.funcs.get(index(i)?).ok_or(Error::InvalidState)?.ty,
                Item::Tag(i) => *view.tags.get(index(i)?).ok_or(Error::InvalidState)?,
                Item::Table(_) | Item::Global(_) | Item::Memory(_) => return Err(Error::Argument),
            };
            signature(view, view.signature(t)?, at(args, 3)?, at(args, 4)?)?
        }
    };
    Ok(Reply::Number(n))
}

fn kind(item: Item) -> f64 {
    f64::from(match item {
        Item::Func(_) => FUNC,
        Item::Table(_) => TABLE,
        Item::Memory(_) => MEMORY,
        Item::Global(_) => GLOBAL,
        Item::Tag(_) => TAG,
    })
}

/// The core interpreter deliberately ignores custom sections. Walk
/// section lengths only, preserving duplicates and original order.
fn custom(bytes: &[u8], target: Option<usize>) -> Result<Custom<'_>, Error> {
    let mut r = Reader::new(bytes, MODULE_HEADER_BYTES);
    let mut count = 0_usize;
    while !r.done() {
        let id = r.byte()?;
        let mut section = r.section()?;
        if id == CUSTOM_SECTION {
            if target == Some(count) {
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
    if target.is_some() {
        return Err(Error::Argument);
    }
    Ok(Custom {
        name: &[],
        payload: &[],
        count,
    })
}

/// Both validation and compilation recognize the same hidden imports.
/// The constants namespace takes precedence, even over wasm:js-string.
pub fn compatible(
    view: &View<'_>,
    import: &Import,
    strings: bool,
    namespace: Option<&[u16]>,
) -> Result<bool, Error> {
    const EXTERN: ValType = ValType::reference(true, HeapType::Extern);
    const STRING: ValType = ValType::reference(false, HeapType::Extern);
    const I32: ValType = ValType::I32;
    const ARRAY: ValType = ValType::reference(true, HeapType::Array);

    if let Some(namespace) = namespace
        && view
            .name(import.module)?
            .encode_utf16()
            .eq(namespace.iter().copied())
    {
        let Item::Global(i) = import.item else {
            return Ok(false);
        };
        let global = view.globals.get(index(i)?).ok_or(Error::InvalidState)?;
        return Ok(!global.mutable
            && matches!(
                global.ty,
                ValType::Ref(RefType {
                    heap: HeapType::Extern,
                    ..
                })
            ));
    }
    if !strings || import.module.slice(view.bytes)? != b"wasm:js-string" {
        return Ok(true);
    }
    let (params, result): (&[ValType], ValType) = match import.name.slice(view.bytes)? {
        b"test" | b"length" => (&[EXTERN], I32),
        b"cast" => (&[EXTERN], STRING),
        b"fromCharCodeArray" => (&[ARRAY, I32, I32], STRING),
        b"intoCharCodeArray" => (&[EXTERN, ARRAY, I32], I32),
        b"fromCharCode" | b"fromCodePoint" => (&[I32], STRING),
        b"charCodeAt" | b"codePointAt" => (&[EXTERN, I32], I32),
        b"concat" => (&[EXTERN, EXTERN], STRING),
        b"substring" => (&[EXTERN, I32, I32], STRING),
        b"equals" | b"compare" => (&[EXTERN, EXTERN], I32),
        _ => return Ok(true),
    };
    let Item::Func(i) = import.item else {
        return Ok(false);
    };
    let id = view.funcs.get(index(i)?).ok_or(Error::InvalidState)?.ty;
    let simple = |t: &Type| t.final_ && t.group.len == 1 && t.supertype.is_none();
    let get = |id| view.types.get(index(id)?).ok_or(Error::InvalidState);
    let (actual, results) = view.signature(id)?;
    if !simple(get(id)?) || results != [result] || actual.len() != params.len() {
        return Ok(false);
    }
    for (&expected, &arg) in params.iter().zip(actual) {
        if expected == ARRAY {
            // Character buffers require a nullable reference to the
            // canonical (array (mut i16)), not an abstract arrayref.
            let ValType::Ref(RefType {
                nullable: true,
                heap: HeapType::Type(i),
            }) = arg
            else {
                return Ok(false);
            };
            let t = get(i)?;
            if !simple(t)
                || !matches!(t.kind, Composite::Array(f) if f.mutable && f.ty == Packed::I16)
            {
                return Ok(false);
            }
        } else if expected != arg {
            return Ok(false);
        }
    }
    Ok(true)
}
