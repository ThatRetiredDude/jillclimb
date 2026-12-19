//! Convert WebAssembly compile options in Web IDL dictionary order.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ErrorKind, ExtensionHost, HostArguments, HostResume, NativeCall, NativeResult, ObjectId,
    OutputError, StringId, Value,
};

use jillclimb_extension_operands::{arg, field, integer, invoke};

pub const FIRST: u32 = OPTIONS;
pub const LAST: u32 = KEY;

const OPTIONS: u32 = 32;
const KEY: u32 = 33;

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
    async fn read<J>(call: &mut NativeCall<'_, J>, names: ObjectId) -> Result<Self, OutputError>
    where
        J: ExtensionHost,
    {
        let count = integer(&call.own_data(names, "length").await?).map_err(|_| OutputError)?;
        let count = u32::try_from(count).map_err(|_| OutputError)?;
        let seen = call.private_map(false).await?;
        let mut duplicate = false;
        for i in 0..count {
            let key @ Value::String(_) = call.own_data(names, i).await? else {
                return Err(OutputError);
            };
            if call.map_get(seen, key)? == Value::Undefined {
                call.map_set(seen, key, Value::Boolean(true)).await?;
            } else {
                duplicate = true;
            }
        }
        let strings = Value::String(call.intern_str("js-string").await?);
        Ok(Self {
            strings: call.map_get(seen, strings)? == Value::Boolean(true),
            duplicate,
        })
    }
}

enum Dictionary {
    Start,
    Builtins(Value),
    Names(Option<ObjectId>),
    Constants(Option<ObjectId>, Value),
    Namespace(Option<ObjectId>, Option<StringId>),
}

impl Dictionary {
    fn resumed(resume: HostResume, value: Value) -> Result<Self, OutputError> {
        let names = || match resume.state {
            Value::Undefined => Ok(None),
            Value::Object(names) => Ok(Some(names)),
            Value::Null
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => Err(OutputError),
        };
        match (resume.step, value) {
            (BUILTINS, Value::Undefined) if resume.state == Value::Undefined => {
                Ok(Self::Names(None))
            }
            (BUILTINS, _) if resume.state == Value::Undefined => Ok(Self::Builtins(value)),
            (NAMES, Value::Object(id)) if resume.state == Value::Undefined => {
                Ok(Self::Names(Some(id)))
            }
            (CONSTANTS, Value::Null | Value::Undefined) => Ok(Self::Namespace(names()?, None)),
            (CONSTANTS, _) => Ok(Self::Constants(names()?, value)),
            (NAMESPACE, Value::String(id)) => Ok(Self::Namespace(names()?, Some(id))),
            _ => Err(OutputError),
        }
    }
}

enum Member {
    Builtins,
    ImportedStringConstants(Option<ObjectId>),
}

enum Normalization {
    Key,
    Namespace(Option<ObjectId>),
}

impl Normalization {
    fn resume(self) -> HostResume {
        match self {
            Self::Key => HostResume {
                step: NORMALIZED_KEY,
                state: Value::Undefined,
            },
            Self::Namespace(names) => HostResume {
                step: NAMESPACE,
                state: names.map_or(Value::Undefined, Value::Object),
            },
        }
    }
}

pub async fn install<J>(
    call: &mut NativeCall<'_, J>,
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

pub async fn dispatch<J>(call: &mut NativeCall<'_, J>) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let reply = match call.resumed() {
        None => None,
        Some((_, Err(reason))) => return Ok(NativeResult::Throw(reason)),
        Some((resume, Ok(value))) => Some((resume, value)),
    };
    let context = call.context().ok_or(OutputError)?;
    let input = arg(call, 0);
    let method = call.method_id().ok_or(OutputError)?;
    if method == KEY {
        if let Some((resume, value)) = reply {
            return match (resume.step, resume.state, value) {
                (NORMALIZED_KEY, Value::Undefined, Value::String(_)) => {
                    Ok(NativeResult::Return(value))
                }
                _ => Err(OutputError),
            };
        }
        // toWellFormed requires a coercible receiver. Web IDL accepts
        // null and undefined here and uses their ordinary string values.
        if matches!(input, Value::Null | Value::Undefined) {
            let literal = if input == Value::Null {
                "null"
            } else {
                "undefined"
            };
            return Ok(NativeResult::Return(Value::String(
                call.intern_str(literal).await?,
            )));
        }
        return normalize(call, context, input, Normalization::Key).await;
    }
    if method != OPTIONS {
        return Err(OutputError);
    }
    let dictionary = match reply {
        None => Dictionary::Start,
        Some((resume, value)) => Dictionary::resumed(resume, value)?,
    };
    let intrinsics = field(call, context, "intrinsics").await?;
    match dictionary {
        Dictionary::Start if matches!(input, Value::Null | Value::Undefined) => {
            finish(call, None, Builtins::default()).await
        }
        Dictionary::Start => get(call, intrinsics, input, Member::Builtins).await,
        Dictionary::Builtins(value @ Value::Object(_)) => {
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
        Dictionary::Builtins(_) => Ok(NativeResult::Error(ErrorKind::Type)),
        Dictionary::Names(names) => {
            get(
                call,
                intrinsics,
                input,
                Member::ImportedStringConstants(names),
            )
            .await
        }
        Dictionary::Constants(names, value) => {
            normalize(call, intrinsics, value, Normalization::Namespace(names)).await
        }
        Dictionary::Namespace(names, namespace) => {
            let builtins = match names {
                None => Builtins::default(),
                Some(names) => Builtins::read(call, names).await?,
            };
            finish(call, namespace, builtins).await
        }
    }
}

async fn get<J>(
    call: &mut NativeCall<'_, J>,
    intrinsics: ObjectId,
    input: Value,
    member: Member,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let (name, step, state) = match member {
        Member::Builtins => ("builtins", BUILTINS, Value::Undefined),
        Member::ImportedStringConstants(names) => (
            "importedStringConstants",
            CONSTANTS,
            names.map_or(Value::Undefined, Value::Object),
        ),
    };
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
    call: &mut NativeCall<'_, J>,
    intrinsics: ObjectId,
    input: Value,
    target: Normalization,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let callee = field(call, intrinsics, "toWellFormed").await?;
    Ok(NativeResult::Call {
        callee,
        receiver: input,
        new_target: None,
        args: HostArguments::None,
        resume: target.resume(),
    })
}

async fn finish<J>(
    call: &mut NativeCall<'_, J>,
    namespace: Option<StringId>,
    builtins: Builtins,
) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let flags = call
        .record(&[
            ("strings", Value::Boolean(builtins.strings)),
            ("namespace", namespace.map_or(Value::Null, Value::String)),
            ("duplicate", Value::Boolean(builtins.duplicate)),
        ])
        .await?;
    Ok(NativeResult::Return(Value::Object(flags)))
}
