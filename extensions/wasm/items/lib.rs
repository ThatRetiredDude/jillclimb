//! Collect an iterable in the callback's associated realm. Tag parameter
//! conversion runs between iterator steps and closes the iterator on error.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ExtensionHost, HostArguments as Args, HostCall, HostResult, HostResume, ObjectId, OutputError,
    Value as Js,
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
const CLOSE: u32 = 9;
const CLOSED: u32 = 10;
const THROW: u32 = 11;

pub async fn dispatch<J>(call: &mut HostCall<'_, J>, ctx: ObjectId) -> Result<HostResult, Error>
where
    J: ExtensionHost,
{
    collect(call, ctx).await.map_err(output_fault)
}

async fn collect<J>(call: &mut HostCall<'_, J>, ctx: ObjectId) -> Result<HostResult, OutputError>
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
            return invalid(call, realm).await;
        }
        let out = call.state(&[("length", Js::Number(0.0))]).await?;
        let empty = field(call, ctx, "empty").await?;
        let state = call
            .state(&[("out", Js::Object(out)), ("empty", Js::Object(empty))])
            .await?;
        return invoke(
            call,
            realm,
            "Object",
            Args::One(input),
            BOXED,
            Js::Object(state),
        )
        .await;
    };
    if resume.step == THROW {
        return Ok(HostResult::Throw(result.unwrap_or_else(|reason| reason)));
    }
    let state = object(resume.state)?;
    // IteratorClose with an incoming throw always preserves that throw.
    if resume.step == CLOSED || resume.step == CLOSE && result.is_err() {
        return Ok(HostResult::Throw(call.own_data(state, "reason").await?));
    }
    let value = match result {
        Err(reason) if resume.step == MAPPED => {
            call.put(state, "reason", reason).await?;
            let iter = call.own_data(state, "iterator").await?;
            return get(call, realm, iter, "return", CLOSE, state).await;
        }
        Err(reason) => return Ok(HostResult::Throw(reason)),
        Ok(v) => v,
    };
    match resume.step {
        BOXED => {
            let key = call.own_data(ctx, "iterator").await?;
            invoke(
                call,
                realm,
                "get",
                Args::Three([value, key, input]),
                METHOD,
                resume.state,
            )
            .await
        }
        METHOD => apply(call, realm, value, input, ITERATOR, state).await,
        ITERATOR | ITEM => {
            if !matches!(value, Js::Object(_)) {
                return invalid(call, realm).await;
            }
            let (save, key, step) = if resume.step == ITERATOR {
                ("iterator", "next", NEXT)
            } else {
                ("item", "done", DONE)
            };
            call.put(state, save, value).await?;
            get(call, realm, value, key, step, state).await
        }
        NEXT => {
            call.put(state, "next", value).await?;
            next(call, realm, state).await
        }
        DONE => {
            if call.truthy(value)? {
                return Ok(HostResult::Return(call.own_data(state, "out").await?));
            }
            let item = call.own_data(state, "item").await?;
            get(call, realm, item, "value", VALUE, state).await
        }
        VALUE | MAPPED => {
            if resume.step == VALUE
                && let Js::Object(mapper) = arg(call, 2)
            {
                return Ok(HostResult::Call {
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
            next(call, realm, state).await
        }
        CLOSE => {
            if !call.is_callable(value)? {
                return Ok(HostResult::Throw(call.own_data(state, "reason").await?));
            }
            let iter = call.own_data(state, "iterator").await?;
            apply(call, realm, value, iter, CLOSED, state).await
        }
        _ => Err(OutputError),
    }
}

async fn invalid<J>(call: &mut HostCall<'_, J>, realm: ObjectId) -> Result<HostResult, OutputError>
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
    call: &mut HostCall<'_, J>,
    realm: ObjectId,
    state: ObjectId,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let method = call.own_data(state, "next").await?;
    let iter = call.own_data(state, "iterator").await?;
    apply(call, realm, method, iter, ITEM, state).await
}

async fn apply<J>(
    call: &mut HostCall<'_, J>,
    realm: ObjectId,
    method: Js,
    receiver: Js,
    step: u32,
    state: ObjectId,
) -> Result<HostResult, OutputError>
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
    call: &mut HostCall<'_, J>,
    realm: ObjectId,
    receiver: Js,
    key: &str,
    step: u32,
    state: ObjectId,
) -> Result<HostResult, OutputError>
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
