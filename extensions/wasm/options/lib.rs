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
const NAMES: u32 = 2;
const CONSTANTS: u32 = 3;
const NAMESPACE: u32 = 4;
const NORMALIZED_KEY: u32 = 7;

/// Facts needed by validation after the entire options dictionary converts.
#[derive(Default)]
struct Builtins {
    strings: bool,
    duplicate: bool,
}

impl Builtins {
    /// Only the private sequence collector supplies names, already converted
    /// to `USVString`. Never consult an iterator on this intermediate list.
    async fn read<J>(call: &mut HostCall<'_, J>, names: ObjectId) -> Result<Self, OutputError>
    where
        J: ExtensionHost,
    {
        let seen = call.private_map(false).await?;
        let mut duplicate = false;
        let mut i = 0u32;
        while let key @ Value::String(_) = call.own_data(names, i).await? {
            if call.map_get(seen, key)? == Value::Undefined {
                call.map_set(seen, key, Value::Boolean(true)).await?;
            } else {
                duplicate = true;
            }
            i = i.checked_add(1).ok_or(OutputError)?;
        }
        let strings = Value::String(call.intern_str("js-string").await?);
        Ok(Self {
            strings: call.map_get(seen, strings)? == Value::Boolean(true),
            duplicate,
        })
    }
}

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
            finish(call, Value::Null, Builtins::default()).await
        }
        START => get(call, intrinsics, input, "builtins", BUILTINS, value).await,
        BUILTINS if matches!(value, Value::Object(_)) => {
            // GroupBy would expose the iterator to a return hook if the
            // key conversion threw. Use the same sequence steps as Tag.
            let key = call.own_data(context, "key").await?;
            invoke(
                call,
                intrinsics,
                "items",
                HostArguments::Three([value, Value::Object(intrinsics), key]),
                NAMES,
                Value::Undefined,
            )
            .await
        }
        BUILTINS if !matches!(value, Value::Undefined) => Ok(HostResult::Error(ErrorKind::Type)),
        BUILTINS | NAMES => {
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
            let builtins = match state {
                Value::Undefined => Builtins::default(),
                Value::Object(names) => Builtins::read(call, names).await?,
                Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => return Err(OutputError),
            };
            finish(call, namespace, builtins).await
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
    builtins: Builtins,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let flags = call
        .record(&[
            ("strings", Value::Boolean(builtins.strings)),
            ("namespace", namespace),
            ("duplicate", Value::Boolean(builtins.duplicate)),
        ])
        .await?;
    Ok(HostResult::Return(Value::Object(flags)))
}
