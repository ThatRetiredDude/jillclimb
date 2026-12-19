//! Prepare native Wasm calls and guest callbacks.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ExtensionHost, HostArguments as Args, NativeCall, NativeResult, ObjectId, Value as Js,
};
use jillclimb_extension_operands::{Signature, arg, invoke, number, output_fault};
use jillclimb_extension_values::{get, ordinal, put};
use willclimb::{Error, FuncAddr, Host, SignatureAddr, Store};
use willclimb_engine as engine;

pub use jillclimb_extension_values::{check_import, link, obj, size};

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
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    target: FuncAddr,
    realm: ObjectId,
) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
    H: Host,
{
    let signature = engine::bridge_signature(store, SignatureAddr::Func(target))?;
    let arity = ordinal(signature.params.len())?;
    let mut digits = [0_u8; 10];
    let mut tail = digits.as_mut_slice();
    let mut i = engine::bridge_function_index(store, target)?;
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
            ("id", num(target.0)?),
        ])
        .await
        .map_err(output_fault)?;
    call.method_in(realm, name, arity, context, FUNCTION, false)
        .await
        .map_err(output_fault)
}

pub async fn check_signature<H>(
    store: &mut Store<'_, H>,
    target: SignatureAddr,
) -> Result<(), Error>
where
    H: Host,
{
    let signature = Signature::exported(store, target)?;
    for sequence in [signature.parameters(), signature.results()] {
        for i in 0..sequence.arity() {
            store.charge(1).await?;
            sequence.at(i)?.exposed()?;
        }
    }
    Ok(())
}

pub async fn callback_error<J>(
    call: &mut NativeCall<'_, J>,
    realm: ObjectId,
    state: ObjectId,
) -> Result<NativeResult, Error>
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

pub async fn suspension<J>(call: &mut NativeCall<'_, J>, entry: Entry) -> Result<ObjectId, Error>
where
    J: ExtensionHost,
{
    let state = call.object(None).await.map_err(output_fault)?;
    put(call, state, "base", num(entry.base)?).await?;
    put(call, state, "receiver", entry.receiver).await?;
    Ok(state)
}

pub async fn input<J>(call: &mut NativeCall<'_, J>, source: Inputs, i: usize) -> Result<Js, Error>
where
    J: ExtensionHost,
{
    match source {
        Inputs::Callback(inputs) | Inputs::Payload(inputs) => get(call, inputs, ordinal(i)?).await,
        Inputs::Arguments => Ok(arg(call, i)),
    }
}

pub async fn request<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    args: Args,
    step: u32,
    state: Js,
) -> Result<NativeResult, Error>
where
    J: ExtensionHost,
{
    invoke(call, ctx, name, args, step, state)
        .await
        .map_err(output_fault)
}

pub fn brand(v: u8) -> Js {
    Js::Number(f64::from(v))
}

pub fn num(v: usize) -> Result<Js, Error> {
    number(v).map(Js::Number)
}
