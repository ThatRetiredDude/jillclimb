//! Collect an iterable in the callback's associated realm. Web IDL sequence
//! conversion (§ 3.2.21.1) converts each item before taking the next step.
//! A failed conversion propagates without looking up `return` on the iterator.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb::{
    ExtensionHost, HostArguments as Args, HostResume, NativeCall, NativeResult, ObjectId,
    OutputError, Value as Js,
};
use jillclimb_extension_operands::{arg, field, integer, invoke, object, output_fault};
use willclimb::Error;

pub const ID: u32 = 170;

const BOXED: u32 = 1;
const METHOD: u32 = 2;
const ITERATOR: u32 = 3;
const NEXT: u32 = 4;
const ITEM: u32 = 5;
const DONE: u32 = 6;
const VALUE: u32 = 7;
const MAPPED: u32 = 8;
pub const THROW: u32 = 11;

pub async fn dispatch<J>(call: &mut NativeCall<'_, J>, ctx: ObjectId) -> Result<NativeResult, Error>
where
    J: ExtensionHost,
{
    collect(call, ctx).await.map_err(output_fault)
}

async fn collect<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let input = arg(call, 0);
    let realm = if let Js::Object(r) = arg(call, 1) {
        r
    } else {
        ctx
    };
    let Some((resume, result)) = call.resumed() else {
        if matches!(input, Js::Null | Js::Undefined) {
            return pin!(invalid(call, realm)).await;
        }
        let out = call.state(&[("length", Js::Number(0.0))]).await?;
        let empty = field(call, ctx, "empty").await?;
        let state = call
            .state(&[("out", Js::Object(out)), ("empty", Js::Object(empty))])
            .await?;
        return pin!(invoke(
            call,
            realm,
            "Object",
            Args::One(input),
            BOXED,
            Js::Object(state),
        ))
        .await;
    };
    if resume.step == THROW {
        return Ok(NativeResult::Throw(result.unwrap_or_else(|reason| reason)));
    }
    let state = object(resume.state)?;
    let value = match result {
        Err(reason) => return Ok(NativeResult::Throw(reason)),
        Ok(v) => v,
    };
    match resume.step {
        BOXED => {
            let key = call.own_data(ctx, "iterator").await?;
            pin!(invoke(
                call,
                realm,
                "get",
                Args::Three([value, key, input]),
                METHOD,
                resume.state,
            ))
            .await
        }
        METHOD => pin!(apply(call, realm, value, input, ITERATOR, state)).await,
        ITERATOR | ITEM => {
            if !matches!(value, Js::Object(_)) {
                return pin!(invalid(call, realm)).await;
            }
            let (save, key, step) = if resume.step == ITERATOR {
                ("iterator", "next", NEXT)
            } else {
                ("item", "done", DONE)
            };
            call.put(state, save, value).await?;
            pin!(get(call, realm, value, key, step, state)).await
        }
        NEXT => {
            call.put(state, "next", value).await?;
            pin!(next(call, realm, state)).await
        }
        DONE => {
            if call.truthy(value)? {
                return Ok(NativeResult::Return(call.own_data(state, "out").await?));
            }
            let item = call.own_data(state, "item").await?;
            pin!(get(call, realm, item, "value", VALUE, state)).await
        }
        VALUE | MAPPED => {
            if resume.step == VALUE
                && let Js::Object(mapper) = arg(call, 2)
            {
                return Ok(NativeResult::Call {
                    callee: mapper,
                    receiver: Js::Undefined,
                    new_target: None,
                    args: Args::One(value),
                    resume: HostResume {
                        step: MAPPED,
                        state: resume.state,
                    },
                });
            }
            let out = field(call, state, "out").await?;
            let len = integer(&call.own_data(out, "length").await?).map_err(|_| OutputError)?;
            let n = u32::try_from(len).map_err(|_| OutputError)?;
            let length = n.checked_add(1).ok_or(OutputError)?;
            call.put(out, n, value).await?;
            call.put(out, "length", Js::Number(f64::from(length)))
                .await?;
            pin!(next(call, realm, state)).await
        }
        _ => Err(OutputError),
    }
}

async fn invalid<J>(
    call: &mut NativeCall<'_, J>,
    realm: ObjectId,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let message = call.intern_str("invalid iterator").await?;
    invoke(
        call,
        realm,
        "TypeError",
        Args::One(Js::String(message)),
        THROW,
        Js::Undefined,
    )
    .await
}

async fn next<J>(
    call: &mut NativeCall<'_, J>,
    realm: ObjectId,
    state: ObjectId,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let method = call.own_data(state, "next").await?;
    let iter = call.own_data(state, "iterator").await?;
    apply(call, realm, method, iter, ITEM, state).await
}

async fn apply<J>(
    call: &mut NativeCall<'_, J>,
    realm: ObjectId,
    method: Js,
    receiver: Js,
    step: u32,
    state: ObjectId,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let empty = call.own_data(state, "empty").await?;
    invoke(
        call,
        realm,
        "apply",
        Args::Three([method, receiver, empty]),
        step,
        Js::Object(state),
    )
    .await
}

async fn get<J>(
    call: &mut NativeCall<'_, J>,
    realm: ObjectId,
    receiver: Js,
    key: &str,
    step: u32,
    state: ObjectId,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let key = Js::String(call.intern_str(key).await?);
    invoke(
        call,
        realm,
        "get",
        Args::Two([receiver, key]),
        step,
        Js::Object(state),
    )
    .await
}
