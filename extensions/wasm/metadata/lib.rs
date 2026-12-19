//! Reflect the validated binary without reparsing executable code.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{ExtensionHost, NativeCall, ObjectId, OutputArray, OutputError, Value as Js};
use jillclimb_extension_charged_bytes::{ChargedImport, CustomSections, all_imports};
use jillclimb_extension_operands::{
    Signature, SignatureSlot, at, import_type, index, number, output_fault,
};
use willclimb::module::{
    Composite, HeapType, Item, Packed, Reader, RefType, Span, Type, ValType, View,
};
use willclimb::{Error, Host, Module, Store};

pub use jillclimb_extension_charged_bytes::ChargedBytes;

pub const FUNC: u8 = 0;
pub const TABLE: u8 = 1;
pub const MEMORY: u8 = 2;
pub const GLOBAL: u8 = 3;
pub const TAG: u8 = 4;

const MODULE_HEADER_BYTES: usize = 8;
const CUSTOM_SECTION: u8 = 0;

const IMPORT_MODULE: usize = 0;
const IMPORT_NAME: usize = 1;
const EXPORT_NAME: usize = 2;
const CUSTOM_NAME: usize = 3;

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

pub enum Reply<'a, 's, H: Host> {
    Number(f64),
    Copy {
        to: usize,
        bytes: ChargedBytes<'a, 's, H>,
    },
}

#[derive(Clone, Copy)]
pub enum Reflection {
    Imports(ObjectId),
    Exports,
    CustomSections(jillclimb::StringId),
}

impl Reflection {
    pub async fn read<H, J>(
        self,
        module: &Module<H>,
        store: &mut Store<'_, H>,
        call: &mut NativeCall<'_, J>,
    ) -> Result<Js, Error>
    where
        H: Host,
        J: ExtensionHost,
    {
        let metadata = store.metadata(module)?;
        let view = metadata.view();
        match self {
            Self::Imports(hidden) => {
                let out = call.array().await.map_err(output_fault)?;
                for (i, import) in (0..view.imports.len()).zip(view.imports) {
                    let index = u32::try_from(i).map_err(|_| Error::Overflow)?;
                    if call.owns_index(hidden, index).await.map_err(output_fault)? {
                        continue;
                    }
                    descriptor(
                        call,
                        &out,
                        Some(name(view, store, import.module).await?),
                        name(view, store, import.name).await?,
                        import.item,
                    )
                    .await
                    .map_err(output_fault)?;
                }
                Ok(Js::Object(out.finish(call).map_err(output_fault)?))
            }
            Self::Exports => {
                let out = call.array().await.map_err(output_fault)?;
                for export in view.exports {
                    descriptor(
                        call,
                        &out,
                        None,
                        name(view, store, export.name).await?,
                        export.item,
                    )
                    .await
                    .map_err(output_fault)?;
                }
                Ok(Js::Object(out.finish(call).map_err(output_fault)?))
            }
            Self::CustomSections(key) => {
                let out = call.array().await.map_err(output_fault)?;
                // The core store does not index custom sections. One walk
                // preserves duplicates and the order in the original binary.
                let mut reader = Reader::at(view.bytes, MODULE_HEADER_BYTES)?;
                while !reader.done() {
                    store.charge(1).await?;
                    let id = reader.byte()?;
                    let mut section = reader.section()?;
                    if id != CUSTOM_SECTION {
                        continue;
                    }
                    let name = name(view, store, section.string()?).await?;
                    let units = call.string(key).map_err(|_| Error::InvalidState)?;
                    if !name.encode_utf16().eq(units.iter().copied()) {
                        continue;
                    }
                    let bytes = section.remaining();
                    let buffer = call.array_buffer(bytes).await.map_err(output_fault)?;
                    call.push(&out, Js::Object(buffer))
                        .await
                        .map_err(output_fault)?;
                }
                Ok(Js::Object(out.finish(call).map_err(output_fault)?))
            }
        }
    }
}

/// Rechecking UTF-8 scans the name even if JS already interned it.
pub async fn name<'a, H>(
    view: &View<'a>,
    store: &mut Store<'_, H>,
    span: Span,
) -> Result<&'a str, Error>
where
    H: Host,
{
    store
        .charge(u64::try_from(span.len).map_err(|_| Error::Overflow)?)
        .await?;
    Ok(view.name(span)?)
}

async fn descriptor<J>(
    call: &mut NativeCall<'_, J>,
    out: &OutputArray<'_>,
    module: Option<&str>,
    name: &str,
    item: Item,
) -> Result<(), OutputError>
where
    J: ExtensionHost,
{
    let name = ("name", Js::String(call.intern_str(name).await?));
    let kind = ("kind", Js::String(call.intern_str(kind_name(item)).await?));
    let record = if let Some(module) = module {
        let module = ("module", Js::String(call.intern_str(module).await?));
        call.record(&[module, name, kind]).await?
    } else {
        call.record(&[name, kind]).await?
    };
    call.push(out, Js::Object(record)).await
}

const fn kind_name(item: Item) -> &'static str {
    match item {
        Item::Func(_) => "function",
        Item::Table(_) => "table",
        Item::Memory(_) => "memory",
        Item::Global(_) => "global",
        Item::Tag(_) => "tag",
    }
}

/// Unindexed metadata must pay for each section walk, even a failed
/// lookup. The costs of walking a binary and copying a result are separate.
pub async fn query<'a, 's, H>(
    store: &'a mut Store<'s, H>,
    module: &'a Module<H>,
    op: Query,
    args: &[Js],
) -> Result<Reply<'a, 's, H>, Error>
where
    H: Host,
{
    let metadata = store.metadata(module)?;
    let view = metadata.view();
    let import = |i: usize| view.imports.get(i).ok_or(Error::Argument);
    let export = |i: usize| view.exports.get(i).ok_or(Error::Argument);
    let idx = || at(args, 2);
    let n = match op {
        Query::ImportCount => number(view.imports.len())?,
        Query::ExportCount => number(view.exports.len())?,
        Query::ImportKind => kind(import(idx()?)?.item),
        Query::ExportKind => kind(export(idx()?)?.item),
        Query::Name => {
            let bytes = match idx()? {
                IMPORT_MODULE => import(at(args, 3)?)?.module.slice(view.bytes)?,
                IMPORT_NAME => import(at(args, 3)?)?.name.slice(view.bytes)?,
                EXPORT_NAME => export(at(args, 3)?)?.name.slice(view.bytes)?,
                CUSTOM_NAME => {
                    let binary = CustomSections::new(store, &metadata).await?;
                    binary.section(at(args, 3)?)?.name
                }
                _ => return Err(Error::Argument),
            };
            if matches!(args.get(4), Some(Js::Object(_))) {
                return Ok(Reply::Copy {
                    to: 4,
                    bytes: ChargedBytes::new(store, bytes).await?,
                });
            }
            number(bytes.len())?
        }
        Query::CustomCount => {
            let binary = CustomSections::new(store, &metadata).await?;
            number(binary.count()?)?
        }
        Query::CustomLength | Query::CustomCopy => {
            let binary = CustomSections::new(store, &metadata).await?;
            let payload = binary.section(idx()?)?.payload;
            if matches!(op, Query::CustomCopy) {
                return Ok(Reply::Copy {
                    to: 3,
                    bytes: ChargedBytes::new(store, payload).await?,
                });
            }
            number(payload.len())?
        }
        Query::ImportType => import_type(&metadata, idx()?)?,
        Query::ImportSignature => {
            Signature::imported(&metadata, idx()?)?.encode(SignatureSlot::read(args)?)?
        }
    };
    store.check()?;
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

/// Both validation and compilation recognize the same hidden imports.
/// The constants namespace takes precedence, even over wasm:js-string.
pub async fn compatible<H>(
    store: &mut Store<'_, H>,
    module: &Module<H>,
    strings: bool,
    namespace: Option<&[u16]>,
) -> Result<bool, Error>
where
    H: Host,
{
    if !strings && namespace.is_none() {
        store.check()?;
        return Ok(true);
    }
    let metadata = store.metadata(module)?;
    all_imports(store, &metadata, |charged| {
        compatible_import(charged, strings, namespace)
    })
    .await
}

fn compatible_import(
    charged: ChargedImport<'_>,
    strings: bool,
    namespace: Option<&[u16]>,
) -> Result<bool, Error> {
    const EXTERN: ValType = ValType::reference(true, HeapType::Extern);
    const STRING: ValType = ValType::reference(false, HeapType::Extern);
    const I32: ValType = ValType::I32;
    const ARRAY: ValType = ValType::reference(true, HeapType::Array);

    let (view, import) = charged.into_parts();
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
        return Ok(!global.mutable()
            && matches!(
                global.ty(),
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
    let id = view.funcs.get(index(i)?).ok_or(Error::InvalidState)?.ty();
    let simple =
        |t: &Type| t.inheritance.is_final() && t.group.len == 1 && t.inheritance.parent().is_none();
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
