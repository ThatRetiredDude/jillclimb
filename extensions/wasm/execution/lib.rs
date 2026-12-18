//! Collect typed imports without publishing keys until linking succeeds.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb::{
    ExtensionHost, HostArguments as Args, HostCall, HostResult, ObjectId,
    RealmIntrinsic as Intrinsic, Value as Js,
};
use jillclimb_extension_metadata::{FUNC, GLOBAL, MEMORY, TABLE, TAG};
use jillclimb_extension_operands::{
    Decoded, arg, index, integer, invoke, number, output_fault, ty,
};
use jillclimb_extension_values::{self as values, encode, exposed, field, get, ordinal, put, slot};
use willclimb::module::{HeapType, Item, ValType};
use willclimb::{Error, Extern, Host, Module, Step, Store};

pub const INSTANCE: u32 = 64;
pub const FUNCTION: u32 = 65;
pub const FIRST: u32 = INSTANCE;
pub const LAST: u32 = FUNCTION;

pub const START: u32 = 0;
pub const PROTOTYPE: u32 = 1;
pub const GROUP: u32 = 2;
pub const IMPORT: u32 = 3;
pub const PARAMETER: u32 = 4;
pub const CALLBACK: u32 = 5;
pub const ITEMS: u32 = 6;
pub const RESULT: u32 = 7;
pub const CALLBACK_ERROR: u32 = 8;
pub const NOTIFY_VIEW: u32 = 9;
pub const NOTIFIED: u32 = 10;
pub const TRAP_OBJECT: u32 = 11;
pub const THROW: u32 = 12;

#[derive(Clone, Copy)]
pub struct Entry {
    pub ctx: ObjectId,
    pub realm: ObjectId,
    pub receiver: Js,
    pub base: usize,
}

#[derive(Clone, Copy)]
pub enum Inputs {
    Arguments,
    Callback(ObjectId),
    Payload(ObjectId),
}

pub async fn exported_function<H, J>(
    store: &Store<'_, H>,
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    id: usize,
    realm: ObjectId,
) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
    H: Host,
{
    let target = Extern::Func(id);
    let arity = ordinal(store.signature(target)?.0.len())?;
    let mut digits = [0_u8; 10];
    let mut tail = digits.as_mut_slice();
    let mut i = store.function_index(target)?;
    loop {
        let (last, rest) = tail.split_last_mut().ok_or(Error::Overflow)?;
        *last = b'0'
            .checked_add(
                u8::try_from(i.checked_rem(10).ok_or(Error::Overflow)?)
                    .map_err(|_| Error::Overflow)?,
            )
            .ok_or(Error::Overflow)?;
        i = i.checked_div(10).ok_or(Error::Overflow)?;
        tail = rest;
        if i == 0 {
            break;
        }
    }
    let start = tail.len();
    let name = core::str::from_utf8(digits.get(start..).ok_or(Error::InvalidState)?)
        .map_err(|_| Error::InvalidState)?;
    let context = call
        .state(&[
            ("ctx", Js::Object(ctx)),
            ("realm", Js::Object(realm)),
            ("id", num(id)?),
        ])
        .await
        .map_err(output_fault)?;
    call.method_in(realm, name, arity, context, FUNCTION, false)
        .await
        .map_err(output_fault)
}

// Reject raw value conversions before the next getter. Wrapped imports
// keep their identity and the linker checks their types after collection.
pub async fn check_import<'a, H, J>(
    store: &mut Store<'a, H>,
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    module: &'a Module<H>,
    i: usize,
    v: Js,
) -> Result<(), Error>
where
    J: ExtensionHost,
    H: Host,
{
    let view = module.view();
    let item = view.imports.get(i).ok_or(Error::InvalidState)?.item;
    if external(call, ctx, item, v).await?.is_some() {
        return Ok(());
    }
    match item {
        Item::Func(_) if call.is_callable(v).map_err(output_fault)? => Ok(()),
        Item::Global(global) => {
            let t = view
                .globals
                .get(index(global)?)
                .ok_or(Error::InvalidState)?
                .ty;
            match (t, v) {
                (ValType::I64, Js::BigInt(_))
                | (ValType::I32 | ValType::F32 | ValType::F64, Js::Number(_)) => Ok(()),
                (ValType::Ref(r), _) => {
                    // These two types can intern arbitrary host values. Wait
                    // until reentrant getters have assigned their keys.
                    if matches!(r.heap, HeapType::Any | HeapType::Extern) {
                        return if v != Js::Null || r.nullable {
                            Ok(())
                        } else {
                            Err(Error::Unlinkable)
                        };
                    }
                    let decoded = encode(call, ctx, ty(view, t)?, v, None)
                        .await
                        .map_err(import_error)?;
                    if matches!(r.heap, HeapType::Type(_)) && v != Js::Null {
                        let Decoded::Value(value) = decoded else {
                            return Err(Error::InvalidState);
                        };
                        store
                            .check_import_global(module, i, value)
                            .await
                            .map_err(import_error)?;
                    }
                    Ok(())
                }
                _ => Err(Error::Unlinkable),
            }
        }
        Item::Func(_) | Item::Table(_) | Item::Memory(_) | Item::Tag(_) => Err(Error::Unlinkable),
    }
}

pub async fn link<'a, H, J>(
    store: &mut Store<'a, H>,
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    module: &'a Module<H>,
    state: ObjectId,
    hidden: ObjectId,
) -> Result<Step, Error>
where
    J: ExtensionHost,
    H: Host,
{
    let view = module.view();
    let pending = call.object(None).await.map_err(output_fault)?;
    let refs = call.object(None).await.map_err(output_fault)?;
    let callbacks = field(call, ctx, "callbacks").await?;
    let base = ordinal(size(get(call, callbacks, "length").await?)?)?;
    let mut next = base;
    let mut imports = store.imports(module).await?;
    for (i, import) in (0..view.imports.len()).zip(view.imports) {
        let value = get(call, state, ordinal(i)?).await?;
        if let Some(ext) = external(call, ctx, import.item, value).await? {
            imports.external(ext)?;
        } else if let Item::Global(g) = import.item {
            let t = view.globals.get(index(g)?).ok_or(Error::InvalidState)?.ty;
            match encode(call, ctx, ty(view, t)?, value, Some(refs))
                .await
                .map_err(import_error)?
            {
                Decoded::Value(value) => imports.immutable(value)?,
                Decoded::Wrap(r) => imports.wrapped(r)?,
            }
        } else {
            let realm = callback_realm(call, ctx, obj(value)?).await?;
            let builtin = call
                .owns_index(hidden, ordinal(i)?)
                .await
                .map_err(output_fault)?;
            let record = call
                .state(&[
                    ("fn", value),
                    ("realm", Js::Object(realm)),
                    ("builtin", Js::Boolean(builtin)),
                ])
                .await
                .map_err(output_fault)?;
            put(call, pending, next, Js::Object(record)).await?;
            imports.external(Extern::Host(next))?;
            next = next.checked_add(1).ok_or(Error::Overflow)?;
        }
    }
    let step = pin!(imports.finish()?.link()).await;
    // Active segments can publish functions before the start function
    // traps. Failed linking alone must leave both registries unchanged.
    if matches!(
        step,
        Ok(_) | Err(Error::Trap(_) | Error::Exception(_) | Error::Exhaustion)
    ) {
        for i in base..next {
            let value = get(call, pending, i).await?;
            put(call, callbacks, i, value).await?;
        }
        put(call, callbacks, "length", Js::Number(f64::from(next))).await?;
        values::commit(call, ctx, refs).await?;
    }
    step
}

pub async fn check_signature<H>(store: &mut Store<'_, H>, target: Extern) -> Result<(), Error>
where
    H: Host,
{
    let (params, results) = store.signature(target)?;
    let view = store.owner(target)?;
    for t in params.iter().chain(results) {
        store.charge(1, 0).await?;
        exposed(ty(view, *t)?)?;
    }
    Ok(())
}

async fn external<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    item: Item,
    value: Js,
) -> Result<Option<Extern>, Error>
where
    J: ExtensionHost,
{
    let Some(r) = slot(call, ctx, value).await? else {
        return Ok(None);
    };
    let got = get(call, r, "kind").await?;
    let id = size(get(call, r, "id").await?)?;
    let (expected, external) = match item {
        Item::Func(_) => (FUNC, Extern::Func(id)),
        Item::Global(_) => (GLOBAL, Extern::Global(id)),
        Item::Memory(_) => (MEMORY, Extern::Memory(id)),
        Item::Table(_) => (TABLE, Extern::Table(id)),
        Item::Tag(_) => (TAG, Extern::Tag(id)),
    };
    Ok((got == brand(expected)).then_some(external))
}

// WebAssembly JS API §5.6 uses the callback's associated realm. Following
// a proxy's target here would reject revoked proxies during import.
async fn callback_realm<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    function: ObjectId,
) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
{
    let error = call
        .associated_intrinsic_by_id(function, Intrinsic::TypeError)
        .map_err(output_fault)?;
    if error == field(call, ctx, "TypeError").await? {
        return Ok(ctx);
    }
    let realm = call.object_in(function, None).await.map_err(output_fault)?;
    for (name, intrinsic) in [
        ("Object", Intrinsic::Object),
        ("objectPrototype", Intrinsic::ObjectPrototype),
        ("Error", Intrinsic::Error),
        ("errorPrototype", Intrinsic::ErrorPrototype),
        ("TypeError", Intrinsic::TypeError),
        ("apply", Intrinsic::ReflectApply),
        ("asIntN", Intrinsic::BigIntAsIntN),
        ("toNumber", Intrinsic::MathMax),
        ("get", Intrinsic::ReflectGet),
        ("Array", Intrinsic::Array),
        ("functionPrototype", Intrinsic::FunctionPrototype),
    ] {
        let id = call
            .associated_intrinsic_by_id(function, intrinsic)
            .map_err(output_fault)?;
        put(call, realm, name, Js::Object(id)).await?;
    }
    Ok(realm)
}

pub async fn callback_error<J>(
    call: &mut HostCall<'_, J>,
    realm: ObjectId,
    state: ObjectId,
) -> Result<HostResult, Error>
where
    J: ExtensionHost,
{
    let message = Js::String(
        call.intern_str("incompatible wasm callback value")
            .await
            .map_err(output_fault)?,
    );
    request(
        call,
        realm,
        "TypeError",
        Args::One(message),
        CALLBACK_ERROR,
        Js::Object(state),
    )
    .await
}

pub async fn suspension<J>(call: &mut HostCall<'_, J>, entry: Entry) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
{
    let state = call.object(None).await.map_err(output_fault)?;
    put(call, state, "base", num(entry.base)?).await?;
    put(call, state, "receiver", entry.receiver).await?;
    Ok(state)
}

pub async fn input<J>(call: &mut HostCall<'_, J>, source: Inputs, i: usize) -> Result<Js, Error>
where
    J: ExtensionHost,
{
    match source {
        Inputs::Callback(inputs) | Inputs::Payload(inputs) => get(call, inputs, ordinal(i)?).await,
        Inputs::Arguments => Ok(arg(call, i)),
    }
}

pub async fn request<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    args: Args,
    step: u32,
    state: Js,
) -> Result<HostResult, Error>
where
    J: ExtensionHost,
{
    invoke(call, ctx, name, args, step, state)
        .await
        .map_err(output_fault)
}

pub const fn obj(value: Js) -> Result<ObjectId, Error> {
    if let Js::Object(id) = value {
        Ok(id)
    } else {
        Err(Error::InvalidState)
    }
}

pub fn size(value: Js) -> Result<usize, Error> {
    usize::try_from(integer(&value)?).map_err(|_| Error::InvalidState)
}

pub fn brand(v: u8) -> Js {
    Js::Number(f64::from(v))
}

pub fn num(v: usize) -> Result<Js, Error> {
    number(v).map(Js::Number)
}

fn import_error(e: Error) -> Error {
    if e == Error::Argument {
        Error::Unlinkable
    } else {
        e
    }
}
