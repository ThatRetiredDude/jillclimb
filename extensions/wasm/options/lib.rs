//! Convert WebAssembly compile options in Web IDL dictionary order.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ErrorKind, ExtensionHost, HostArguments, HostCall, HostResult, HostResume, ObjectId,
    OutputError, Value,
};

use jillclimb_extension_operands::{arg, field, invoke};

pub const FIRST: u32 = OPTIONS;
pub const LAST: u32 = KEY;

const OPTIONS: u32 = 32;
const KEY: u32 = 33;

const START: u32 = 0;
const BUILTINS: u32 = 1;
const GROUPS: u32 = 2;
const CONSTANTS: u32 = 3;
const NAMESPACE: u32 = 4;
const VALUES: u32 = 5;
const STRING_VALUES: u32 = 6;
const NORMALIZED_KEY: u32 = 7;

pub async fn install<J>(
    call: &mut HostCall<'_, J>,
    intrinsics: ObjectId,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let key = call.method("name", 1, intrinsics, KEY, false).await?;
    let context = call
        .record(&[
            ("key", Value::Object(key)),
            ("intrinsics", Value::Object(intrinsics)),
        ])
        .await?;
    let options = call.method("options", 1, context, OPTIONS, false).await?;
    Ok(options)
}

pub async fn dispatch<J>(call: &mut HostCall<'_, J>) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let (step, state, value) = match call.resumed() {
        None => (START, Value::Undefined, Value::Undefined),
        Some((_, Err(reason))) => return Ok(HostResult::Throw(reason)),
        Some((resume, Ok(value))) => (resume.step, resume.state, value),
    };
    let context = call.context().ok_or(OutputError)?;
    let input = arg(call, 0);
    if call.method_id() == Some(KEY) {
        if step == NORMALIZED_KEY {
            return Ok(HostResult::Return(value));
        }
        // toWellFormed requires a coercible receiver. Web IDL accepts
        // null and undefined here and uses their ordinary string values.
        if matches!(input, Value::Null | Value::Undefined) {
            let literal = if input == Value::Null {
                "null"
            } else {
                "undefined"
            };
            return Ok(HostResult::Return(Value::String(
                call.intern_str(literal).await?,
            )));
        }
        return normalize(call, context, input, NORMALIZED_KEY, Value::Undefined).await;
    }
    let intrinsics = field(call, context, "intrinsics").await?;
    match step {
        START if matches!(input, Value::Null | Value::Undefined) => {
            finish(call, Value::Null, false, false).await
        }
        START => get(call, intrinsics, input, "builtins", BUILTINS, value).await,
        BUILTINS if matches!(value, Value::Object(_)) => {
            // GroupBy handles the iterator protocol, including IteratorClose
            // if converting an element throws. Its result has no prototype.
            let key = call.own_data(context, "key").await?;
            invoke(
                call,
                intrinsics,
                "groupBy",
                HostArguments::Two([value, key]),
                GROUPS,
                Value::Undefined,
            )
            .await
        }
        BUILTINS if !matches!(value, Value::Undefined) => Ok(HostResult::Error(ErrorKind::Type)),
        BUILTINS | GROUPS => {
            get(
                call,
                intrinsics,
                input,
                "importedStringConstants",
                CONSTANTS,
                value,
            )
            .await
        }
        CONSTANTS if !matches!(value, Value::Null | Value::Undefined) => {
            normalize(call, intrinsics, value, NAMESPACE, state).await
        }
        CONSTANTS | NAMESPACE => {
            let namespace = if step == CONSTANTS {
                Value::Null
            } else {
                value
            };
            let Value::Object(groups) = state else {
                return finish(call, namespace, false, false).await;
            };
            let strings = call.own_data(groups, "js-string").await?;
            let next = if matches!(strings, Value::Object(_)) {
                STRING_VALUES
            } else {
                VALUES
            };
            invoke(
                call,
                intrinsics,
                "values",
                HostArguments::One(state),
                next,
                namespace,
            )
            .await
        }
        VALUES | STRING_VALUES => {
            let Value::Object(values) = value else {
                return Err(OutputError);
            };
            let mut duplicate = false;
            let mut i = 0u32;
            while let Value::Object(group) = call.own_data(values, i).await? {
                if call.owns_index(group, 1).await? {
                    duplicate = true;
                    break;
                }
                i = i.checked_add(1).ok_or(OutputError)?;
            }
            finish(call, state, step == STRING_VALUES, duplicate).await
        }
        _ => Err(OutputError),
    }
}

async fn get<J>(
    call: &mut HostCall<'_, J>,
    intrinsics: ObjectId,
    input: Value,
    name: &str,
    step: u32,
    state: Value,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let key = Value::String(call.intern_str(name).await?);
    invoke(
        call,
        intrinsics,
        "get",
        HostArguments::Two([input, key]),
        step,
        state,
    )
    .await
}

async fn normalize<J>(
    call: &mut HostCall<'_, J>,
    intrinsics: ObjectId,
    input: Value,
    step: u32,
    state: Value,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let callee = field(call, intrinsics, "toWellFormed").await?;
    Ok(HostResult::Call {
        callee,
        receiver: input,
        new_target: None,
        args: HostArguments::None,
        resume: HostResume { step, state },
    })
}

async fn finish<J>(
    call: &mut HostCall<'_, J>,
    namespace: Value,
    strings: bool,
    duplicate: bool,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let flags = call
        .record(&[
            ("strings", Value::Boolean(strings)),
            ("namespace", namespace),
            ("duplicate", Value::Boolean(duplicate)),
        ])
        .await?;
    Ok(HostResult::Return(Value::Object(flags)))
}
