//! WebAssembly promises and the per-instance `JSTag`.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ExtensionHost, HostArguments, HostCall, HostResult, HostResume, ObjectId, OutputError, Value,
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

pub async fn install<J>(call: &mut HostCall<'_, J>, ctx: ObjectId) -> Result<ObjectId, OutputError>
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

pub async fn dispatch<J>(call: &mut HostCall<'_, J>) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let ctx = call.context().ok_or(OutputError)?;
    let method = call.method_id().ok_or(OutputError)?;
    let source = arg(call, 0);
    let second = arg(call, 1);
    let Some((resume, result)) = call.resumed() else {
        return match method {
            JSTAG => Ok(HostResult::Return(call.own_data(ctx, "jsTag").await?)),
            COMPILE => construct(call, ctx, "Module", source, second, MODULE).await,
            INSTANTIATE => {
                if let Value::Object(slot) = brand(call, ctx, source).await?
                    && call.own_data(slot, "kind").await? == MODULE_BRAND
                {
                    return construct(call, ctx, "Instance", source, second, INSTANCE).await;
                }
                let options = arg(call, 2);
                construct(call, ctx, "Module", source, options, MODULE).await
            }
            JOB => {
                let intrinsics = field(call, ctx, "intrinsics").await?;
                let module = call.own_data(ctx, "module").await?;
                let imports = call.own_data(ctx, "imports").await?;
                construct(call, intrinsics, "Instance", module, imports, INSTANCE).await
            }
            _ => Err(OutputError),
        };
    };
    // A thrown reaction already rejects its promise. Only the synchronous
    // part of a public method needs an explicit rejection.
    let value = match result {
        Ok(value) => value,
        Err(reason) if method == JOB || resume.step == PROMISE => {
            return Ok(HostResult::Throw(reason));
        }
        Err(reason) => return promise(call, ctx, "reject", reason).await,
    };
    match resume.step {
        MODULE if method == INSTANTIATE => {
            // Copy and validate the bytes now. Touch imports on the next
            // turn. The queue owns the method and its snapshotable context.
            let saved = call
                .record(&[
                    ("intrinsics", Value::Object(ctx)),
                    ("module", value),
                    ("imports", second),
                ])
                .await?;
            let job = call.method("", 0, saved, JOB, false).await?;
            promise(call, ctx, "enqueue", Value::Object(job)).await
        }
        INSTANCE if method == JOB => {
            let module = call.own_data(ctx, "module").await?;
            let pair = call
                .record(&[("module", module), ("instance", value)])
                .await?;
            Ok(HostResult::Return(Value::Object(pair)))
        }
        MODULE | INSTANCE => promise(call, ctx, "resolve", value).await,
        PROMISE => Ok(HostResult::Return(value)),
        _ => Err(OutputError),
    }
}

async fn construct<J>(
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    first: Value,
    second: Value,
    step: u32,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let ctor = field(call, ctx, name).await?;
    Ok(HostResult::Call {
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
    call: &mut HostCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    value: Value,
) -> Result<HostResult, OutputError>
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
    Ok(HostResult::Call {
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
