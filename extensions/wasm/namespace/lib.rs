//! WebAssembly promises and the per-instance `JSTag`.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ExtensionHost, HostArguments, HostResume, NativeCall, NativeResult, ObjectId, OutputError,
    Value,
};
use jillclimb_extension_operands::{MODULE_BRAND, arg, brand, field};

pub const FIRST: u32 = JSTAG;
pub const LAST: u32 = JOB;

const JSTAG: u32 = 48;
const COMPILE: u32 = 49;
const INSTANTIATE: u32 = 50;
const JOB: u32 = 51;

const MODULE: u32 = 2;
const INSTANCE: u32 = 3;
const PROMISE: u32 = 4;

enum Constructor {
    Module,
    Instance,
}

/// A constructor and the promise helpers must return objects. A guest
/// exception, on the other hand, may carry any value.
enum Next {
    Resolve(ObjectId),
    Enqueue(ObjectId),
    Pair(ObjectId),
    Promise(ObjectId),
    Reject(Value),
    Throw(Value),
}

/// A successful construction may run a guest then getter or enqueue a job.
pub enum Reply {
    Publish(NativeResult),
    Forward(NativeResult),
}

const fn accept(
    method: u32,
    resume: HostResume,
    result: Result<Value, Value>,
) -> Result<Next, OutputError> {
    if !matches!(resume.state, Value::Undefined) {
        return Err(OutputError);
    }
    match (method, resume.step, result) {
        (COMPILE, MODULE, Ok(Value::Object(value)))
        | (INSTANTIATE, INSTANCE, Ok(Value::Object(value))) => Ok(Next::Resolve(value)),
        (INSTANTIATE, MODULE, Ok(Value::Object(value))) => Ok(Next::Enqueue(value)),
        (JOB, INSTANCE, Ok(Value::Object(value))) => Ok(Next::Pair(value)),
        (COMPILE | INSTANTIATE, PROMISE, Ok(Value::Object(value))) => Ok(Next::Promise(value)),
        (COMPILE, MODULE, Err(reason)) | (INSTANTIATE, MODULE | INSTANCE, Err(reason)) => {
            Ok(Next::Reject(reason))
        }
        (JOB, INSTANCE, Err(reason)) | (COMPILE | INSTANTIATE, PROMISE, Err(reason)) => {
            Ok(Next::Throw(reason))
        }
        _ => Err(OutputError),
    }
}

pub async fn install<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let tag = call.method("get JSTag", 0, ctx, JSTAG, false).await?;
    let compile = call.method("compile", 1, ctx, COMPILE, false).await?;
    let instantiate = call
        .method("instantiate", 1, ctx, INSTANTIATE, false)
        .await?;
    let methods = call
        .record(&[
            ("getTag", Value::Object(tag)),
            ("compile", Value::Object(compile)),
            ("instantiate", Value::Object(instantiate)),
        ])
        .await?;
    Ok(methods)
}

pub async fn dispatch<J>(call: &mut NativeCall<'_, J>) -> Result<Reply, OutputError>
where
    J: ExtensionHost,
{
    let ctx = call.context().ok_or(OutputError)?;
    let method = call.method_id().ok_or(OutputError)?;
    let source = arg(call, 0);
    let second = arg(call, 1);
    let Some((resume, result)) = call.resumed() else {
        return match method {
            JSTAG => Ok(NativeResult::Return(call.own_data(ctx, "jsTag").await?)),
            COMPILE => construct(call, ctx, Constructor::Module, source, second).await,
            INSTANTIATE => {
                if let Value::Object(slot) = brand(call, ctx, source).await?
                    && call.own_data(slot, "kind").await? == MODULE_BRAND
                {
                    construct(call, ctx, Constructor::Instance, source, second).await
                } else {
                    let options = arg(call, 2);
                    construct(call, ctx, Constructor::Module, source, options).await
                }
            }
            JOB => {
                let intrinsics = field(call, ctx, "intrinsics").await?;
                let module = call.own_data(ctx, "module").await?;
                let imports = call.own_data(ctx, "imports").await?;
                construct(call, intrinsics, Constructor::Instance, module, imports).await
            }
            _ => Err(OutputError),
        }
        .map(Reply::Forward);
    };
    // Only valid construction replies can enqueue a job or touch guest
    // then getters. A thrown reaction already rejects its promise.
    match accept(method, resume, result)? {
        Next::Throw(reason) => return Ok(Reply::Forward(NativeResult::Throw(reason))),
        Next::Reject(reason) => {
            return promise(call, ctx, "reject", reason)
                .await
                .map(Reply::Forward);
        }
        Next::Enqueue(module) => {
            // Copy and validate the bytes now. Touch imports on the next
            // turn. The queue owns the method and its snapshotable context.
            let saved = call
                .record(&[
                    ("intrinsics", Value::Object(ctx)),
                    ("module", Value::Object(module)),
                    ("imports", second),
                ])
                .await?;
            let job = call.method("", 0, saved, JOB, false).await?;
            promise(call, ctx, "enqueue", Value::Object(job)).await
        }
        Next::Pair(instance) => {
            let module = call.own_data(ctx, "module").await?;
            let pair = call
                .record(&[("module", module), ("instance", Value::Object(instance))])
                .await?;
            Ok(NativeResult::Return(Value::Object(pair)))
        }
        Next::Resolve(value) => promise(call, ctx, "resolve", Value::Object(value)).await,
        Next::Promise(value) => {
            return Ok(Reply::Forward(NativeResult::Return(Value::Object(value))));
        }
    }
    .map(Reply::Publish)
}

async fn construct<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    constructor: Constructor,
    first: Value,
    second: Value,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let (name, step) = match constructor {
        Constructor::Module => ("Module", MODULE),
        Constructor::Instance => ("Instance", INSTANCE),
    };
    let ctor = field(call, ctx, name).await?;
    Ok(NativeResult::Call {
        callee: ctor,
        receiver: Value::Undefined,
        new_target: Some(ctor),
        args: HostArguments::Two([first, second]),
        resume: HostResume {
            step,
            state: Value::Undefined,
        },
    })
}

async fn promise<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    value: Value,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let receiver = call
        .own_data(
            ctx,
            if name == "enqueue" {
                "ready"
            } else {
                "Promise"
            },
        )
        .await?;
    Ok(NativeResult::Call {
        callee: field(call, ctx, name).await?,
        receiver,
        new_target: None,
        args: HostArguments::One(value),
        resume: HostResume {
            step: PROMISE,
            state: Value::Undefined,
        },
    })
}
