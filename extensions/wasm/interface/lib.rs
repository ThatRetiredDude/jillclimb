//! WebAssembly interface prototypes and native error constructors.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ErrorKind, ExtensionHost, HostArguments, HostAttributes, NativeCall, NativeResult, ObjectId,
    OutputError, RealmIntrinsic, Value,
};
use jillclimb_extension_metadata::{GLOBAL, MEMORY, TABLE, TAG};
use jillclimb_extension_operands::{arg, at, field, invoke, object};

pub const FIRST: u32 = PROTOTYPE;
pub const LAST: u32 = 10;

const MODULE: u8 = 5;
pub const INSTANCE: u8 = 6;
pub const EXCEPTION: u8 = 7;
const COMPILE_ERROR: u8 = 8;
const LINK_ERROR: u8 = 9;
pub const RUNTIME_ERROR: u8 = 10;

pub const PROTOTYPE: u32 = 7;

const START: u32 = 0;
const GOT_PROTOTYPE: u32 = 1;
const MADE_ERROR: u32 = 4;
const DONE: u32 = 5;

#[derive(Clone, Copy)]
enum Interface {
    Object(&'static str),
    Error(&'static str),
}

impl Interface {
    const fn from_id(id: u8) -> Result<Self, OutputError> {
        Ok(match id {
            TABLE => Self::Object("WebAssembly.Table"),
            MEMORY => Self::Object("WebAssembly.Memory"),
            GLOBAL => Self::Object("WebAssembly.Global"),
            TAG => Self::Object("WebAssembly.Tag"),
            MODULE => Self::Object("WebAssembly.Module"),
            INSTANCE => Self::Object("WebAssembly.Instance"),
            EXCEPTION => Self::Object("WebAssembly.Exception"),
            COMPILE_ERROR => Self::Error("CompileError"),
            LINK_ERROR => Self::Error("LinkError"),
            RUNTIME_ERROR => Self::Error("RuntimeError"),
            _ => return Err(OutputError),
        })
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Object(name) | Self::Error(name) => name,
        }
    }

    async fn create<J>(
        self,
        call: &mut NativeCall<'_, J>,
        intrinsics: ObjectId,
        base: ObjectId,
        ctor: Option<ObjectId>,
    ) -> Result<ObjectId, OutputError>
    where
        J: ExtensionHost,
    {
        let proto = call.object(Some(base)).await?;
        if let Some(ctor) = ctor {
            call.define_data(
                proto,
                "constructor",
                Value::Object(ctor),
                HostAttributes::PROPERTY,
            )
            .await?;
        }
        let name = Value::String(call.intern_str(self.name()).await?);
        match self {
            Self::Object(_) => {
                let Value::Symbol(key) = call.own_data(intrinsics, "tagSymbol").await? else {
                    return Err(OutputError);
                };
                let attrs = HostAttributes {
                    writable: false,
                    ..HostAttributes::PROPERTY
                };
                call.define_data(proto, key, name, attrs).await?;
            }
            Self::Error(_) => {
                call.define_data(proto, "name", name, HostAttributes::PROPERTY)
                    .await?;
                let empty = Value::String(call.intern_str("").await?);
                call.define_data(proto, "message", empty, HostAttributes::PROPERTY)
                    .await?;
            }
        }
        Ok(proto)
    }
}

/// Capture pristine intrinsics once. All methods share the original grant
/// and their private context stays on the snapshotable guest heap.
pub async fn install<J>(
    call: &mut NativeCall<'_, J>,
    intrinsics: ObjectId,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let prototype = call
        .method("prototype", 3, intrinsics, PROTOTYPE, false)
        .await?;
    call.define_data(
        intrinsics,
        "prototype",
        Value::Object(prototype),
        HostAttributes::FIXED,
    )
    .await?;
    let error = field(call, intrinsics, "Error").await?;
    let base = field(call, intrinsics, "errorPrototype").await?;
    for id in [COMPILE_ERROR, LINK_ERROR, RUNTIME_ERROR] {
        let kind = Interface::from_id(id)?;
        let name = kind.name();
        let constructor = call
            .method(name, 1, intrinsics, u32::from(id), true)
            .await?;
        call.set_prototype(constructor, error).await?;
        let proto = kind
            .create(call, intrinsics, base, Some(constructor))
            .await?;
        call.define_data(
            constructor,
            "prototype",
            Value::Object(proto),
            HostAttributes::FIXED,
        )
        .await?;
        call.define_data(
            intrinsics,
            name,
            Value::Object(constructor),
            HostAttributes::FIXED,
        )
        .await?;
    }
    Ok(intrinsics)
}

/// Read newTarget.prototype once, in the constructor's realm, after Web IDL
/// argument conversion. Error constructors do this before converting message.
pub async fn dispatch<J>(call: &mut NativeCall<'_, J>) -> Result<NativeResult, OutputError>
where
    J: ExtensionHost,
{
    let (step, state, result) = match call.resumed() {
        None => (START, Value::Undefined, Value::Undefined),
        Some((_, Err(reason))) => return Ok(NativeResult::Throw(reason)),
        Some((resume, Ok(value))) => (resume.step, resume.state, value),
    };
    let method = call.method_id().ok_or(OutputError)?;
    let intrinsics = call.context().ok_or(OutputError)?;
    let id = if method == PROTOTYPE {
        u8::try_from(at(call.arguments(), 2).map_err(|_| OutputError)?).map_err(|_| OutputError)?
    } else {
        u8::try_from(method).map_err(|_| OutputError)?
    };
    let kind = Interface::from_id(id)?;

    let proto = match step {
        START => {
            let target = if method == PROTOTYPE {
                object(arg(call, 0))?
            } else if let Some(target) = call.new_target() {
                target
            } else {
                field(call, intrinsics, kind.name()).await?
            };
            let key = call.intern_str("prototype").await?;
            let target = Value::Object(target);
            return invoke(
                call,
                intrinsics,
                "get",
                HostArguments::Two([target, Value::String(key)]),
                GOT_PROTOTYPE,
                target,
            )
            .await;
        }
        GOT_PROTOTYPE if matches!(result, Value::Object(_)) => result,
        GOT_PROTOTYPE => {
            let (intrinsic, key) = match kind {
                Interface::Object(_) => (RealmIntrinsic::ObjectPrototype, "objectPrototype"),
                Interface::Error(_) => (RealmIntrinsic::ErrorPrototype, "errorPrototype"),
            };
            let Some(base) = call.function_intrinsic(object(state)?, intrinsic).await? else {
                return Ok(NativeResult::Error(ErrorKind::Type));
            };
            let proto = if base == field(call, intrinsics, key).await? {
                let ctor = if method == PROTOTYPE {
                    object(arg(call, 1))?
                } else {
                    field(call, intrinsics, kind.name()).await?
                };
                field(call, ctor, "prototype").await?
            } else {
                fallback(call, intrinsics, base, id).await?
            };
            Value::Object(proto)
        }
        MADE_ERROR => {
            return invoke(
                call,
                intrinsics,
                "setPrototypeOf",
                HostArguments::Two([result, state]),
                DONE,
                Value::Undefined,
            )
            .await;
        }
        DONE => return Ok(NativeResult::Return(result)),
        _ => return Err(OutputError),
    };
    if method == PROTOTYPE {
        return Ok(NativeResult::Return(proto));
    }
    // The intrinsic Error handles message coercion, cause and the error brand.
    let args = HostArguments::Two([arg(call, 0), arg(call, 1)]);
    invoke(call, intrinsics, "Error", args, MADE_ERROR, proto).await
}

/// A foreign realm receives a stable prototype without inheriting a
/// capability from the realm that installed the extension.
pub async fn fallback<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    base: ObjectId,
    id: u8,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let registry = field(call, ctx, "fallbacks").await?;
    let table = if let Value::Object(table) = call.map_get(registry, Value::Object(base))? {
        table
    } else {
        let table = call.object(None).await?;
        call.map_set(registry, Value::Object(base), Value::Object(table))
            .await?;
        table
    };
    let kind = Interface::from_id(id)?;
    if let Value::Object(existing) = call.own_data(table, kind.name()).await? {
        return Ok(existing);
    }
    let result = kind.create(call, ctx, base, None).await?;
    call.put(table, kind.name(), Value::Object(result)).await?;
    Ok(result)
}

pub async fn constructor<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    name: &str,
    id: u32,
    arity: u32,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let ctor = call.method(name, arity, ctx, id, true).await?;
    let proto = call.record(&[]).await?;
    call.define_data(
        proto,
        "constructor",
        Value::Object(ctor),
        HostAttributes::PROPERTY,
    )
    .await?;
    call.define_data(
        ctor,
        "prototype",
        Value::Object(proto),
        HostAttributes::FIXED,
    )
    .await?;
    call.put(ctx, name, Value::Object(ctor)).await?;
    Ok(proto)
}
pub async fn accessor<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    proto: ObjectId,
    name: &str,
    get: (&str, u32),
    set: Option<(&str, u32)>,
) -> Result<(), OutputError>
where
    J: ExtensionHost,
{
    let get = call.method(get.0, 0, ctx, get.1, false).await?;
    let set = match set {
        Some((name, id)) => Some(call.method(name, 1, ctx, id, false).await?),
        None => None,
    };
    call.define_accessor(proto, name, get, set).await
}
pub async fn method<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
    proto: ObjectId,
    name: &str,
    id: u32,
    arity: u32,
) -> Result<(), OutputError>
where
    J: ExtensionHost,
{
    let f = call.method(name, arity, ctx, id, false).await?;
    call.define_data(proto, name, Value::Object(f), HostAttributes::DATA)
        .await
}
