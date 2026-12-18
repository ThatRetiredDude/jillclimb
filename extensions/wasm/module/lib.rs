//! Module construction and reflection. Guest getters run on the VM stack.
//! No binary or store borrow survives a guest call.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ErrorKind, ExtensionHost, HostArguments, HostAttributes, HostCall, HostResult, HostResume,
    ObjectId, OutputError, StringId, Value as Js,
};
use jillclimb_extension_metadata::{Reflection, name};
use jillclimb_extension_operands::{
    MODULE_BRAND, arg, at, brand, field, invoke, number, object, output_fault,
};
use willclimb::{Error, Host, Store, module::View};

pub const FIRST: u32 = MODULE;
pub const LAST: u32 = INSTANCE_EXPORTS;

const MODULE: u32 = 16;
const VALIDATE: u32 = 17;
const IMPORTS: u32 = 18;
const EXPORTS: u32 = 19;
const SECTIONS: u32 = 20;
const INSTANCE_EXPORTS: u32 = 21;
const INSTANCE_BRAND: Js = Js::Number(6.0);

const OPTIONS: u32 = 1;
const PROTOTYPE: u32 = 2;
const FAILED: u32 = 4;
const SLOT: u32 = 5;
const NAME: u32 = 6;

pub enum Action {
    Complete(HostResult),
    Parse(Options, Option<ObjectId>),
    Reflect(usize, Reflection),
}

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub strings: bool,
    pub duplicate: bool,
    pub namespace: Option<StringId>,
}

pub async fn install<J>(call: &mut HostCall<'_, J>, ctx: ObjectId) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let module = call.method("Module", 1, ctx, MODULE, true).await?;
    let proto = call.record(&[]).await?;
    call.define_data(
        proto,
        "constructor",
        Js::Object(module),
        HostAttributes::PROPERTY,
    )
    .await?;
    call.define_data(
        module,
        "prototype",
        Js::Object(proto),
        HostAttributes::FIXED,
    )
    .await?;
    for (name, length, id) in [
        ("imports", 1, IMPORTS),
        ("exports", 1, EXPORTS),
        ("customSections", 2, SECTIONS),
    ] {
        let method = call.method(name, length, ctx, id, false).await?;
        call.define_data(module, name, Js::Object(method), HostAttributes::DATA)
            .await?;
    }
    let validate = call.method("validate", 1, ctx, VALIDATE, false).await?;
    let getter = call
        .method("get exports", 0, ctx, INSTANCE_EXPORTS, false)
        .await?;
    let result = call
        .record(&[
            ("Module", Js::Object(module)),
            ("validate", Js::Object(validate)),
            ("exportsGetter", Js::Object(getter)),
        ])
        .await?;
    Ok(result)
}

pub async fn dispatch<J>(call: &mut HostCall<'_, J>) -> Result<Action, OutputError>
where
    J: ExtensionHost,
{
    let ctx = call.context().ok_or(OutputError)?;
    let method = call.method_id().ok_or(OutputError)?;
    let type_error = Action::Complete(HostResult::Error(ErrorKind::Type));
    let (resume, value) = match call.resumed() {
        Some((_, Err(reason))) => return Ok(Action::Complete(HostResult::Throw(reason))),
        Some((resume, Ok(value))) => (resume, value),
        None => {
            let input = match method {
                MODULE | VALIDATE => {
                    // Web IDL checks the buffer brand before converting options.
                    // Read the actual bytes only after all getters have finished.
                    if (method == MODULE && call.new_target().is_none())
                        || !call.is_buffer_source(0).map_err(|_| OutputError)?
                    {
                        return Ok(type_error);
                    }
                    if matches!(arg(call, 1), Js::Null | Js::Undefined) {
                        if method == VALIDATE {
                            return Ok(Action::Parse(Options::default(), None));
                        }
                        // Only this constructor has a known, fixed prototype.
                        let ctor = field(call, ctx, "Module").await?;
                        if call.new_target() == Some(ctor) {
                            let proto = field(call, ctor, "prototype").await?;
                            let receiver = call.object(Some(proto)).await?;
                            return Ok(Action::Parse(Options::default(), Some(receiver)));
                        }
                    }
                    let input = arg(call, 1);
                    return Ok(Action::Complete(
                        invoke(
                            call,
                            ctx,
                            "options",
                            HostArguments::One(input),
                            OPTIONS,
                            Js::Undefined,
                        )
                        .await?,
                    ));
                }
                INSTANCE_EXPORTS => call.receiver(),
                IMPORTS | EXPORTS | SECTIONS => arg(call, 0),
                _ => return Err(OutputError),
            };
            (
                HostResume {
                    step: SLOT,
                    state: Js::Undefined,
                },
                brand(call, ctx, input).await?,
            )
        }
    };
    Ok(match resume.step {
        OPTIONS if method == MODULE => {
            let ctor = call.own_data(ctx, "Module").await?;
            let target = call.new_target().ok_or(OutputError)?;
            Action::Complete(
                invoke(
                    call,
                    ctx,
                    "prototype",
                    HostArguments::Three([Js::Object(target), ctor, MODULE_BRAND]),
                    PROTOTYPE,
                    value,
                )
                .await?,
            )
        }
        OPTIONS | PROTOTYPE => {
            let (flags, receiver) = if resume.step == PROTOTYPE {
                (
                    object(resume.state)?,
                    Some(call.object(Some(object(value)?)).await?),
                )
            } else {
                (object(value)?, None)
            };
            let strings = call.own_data(flags, "strings").await? == Js::Boolean(true);
            let duplicate = call.own_data(flags, "duplicate").await? == Js::Boolean(true);
            let namespace = match call.own_data(flags, "namespace").await? {
                Js::String(key) => Some(key),
                Js::Null => None,
                Js::Undefined
                | Js::Boolean(_)
                | Js::Number(_)
                | Js::Object(_)
                | Js::Symbol(_)
                | Js::BigInt(_) => return Err(OutputError),
            };
            Action::Parse(
                Options {
                    strings,
                    duplicate,
                    namespace,
                },
                receiver,
            )
        }
        FAILED => Action::Complete(HostResult::Throw(value)),
        SLOT => {
            let Js::Object(slot) = value else {
                return Ok(type_error);
            };
            let kind = call.own_data(slot, "kind").await?;
            if method == INSTANCE_EXPORTS {
                if kind != INSTANCE_BRAND {
                    return Ok(type_error);
                }
                return Ok(Action::Complete(HostResult::Return(
                    call.own_data(slot, "exports").await?,
                )));
            }
            if kind != MODULE_BRAND {
                return Ok(type_error);
            }
            let id = call.own_data(slot, "id").await?;
            let module = at(&[id], 0).map_err(|_| OutputError)?;
            match method {
                IMPORTS => Action::Reflect(
                    module,
                    Reflection::Imports(object(call.own_data(slot, "hidden").await?)?),
                ),
                EXPORTS => Action::Reflect(module, Reflection::Exports),
                SECTIONS => {
                    if call.arguments().len() < 2 {
                        return Ok(type_error);
                    }
                    // String#concat performs ToString with the string hint and rejects symbols.
                    let input = arg(call, 1);
                    let callee = field(call, ctx, "concat").await?;
                    let receiver = Js::String(call.intern_str("").await?);
                    Action::Complete(HostResult::Call {
                        callee,
                        receiver,
                        new_target: None,
                        args: HostArguments::One(input),
                        resume: HostResume {
                            step: NAME,
                            state: id,
                        },
                    })
                }
                _ => return Err(OutputError),
            }
        }
        NAME => {
            let Js::String(key) = value else {
                return Err(OutputError);
            };
            Action::Reflect(
                at(&[resume.state], 0).map_err(|_| OutputError)?,
                Reflection::CustomSections(key),
            )
        }
        _ => return Err(OutputError),
    })
}

pub async fn rejected<J>(
    call: &mut HostCall<'_, J>,
    builtin: bool,
) -> Result<HostResult, OutputError>
where
    J: ExtensionHost,
{
    let ctx = call.context().ok_or(OutputError)?;
    let message = if builtin {
        "incompatible WebAssembly built-in"
    } else {
        "invalid WebAssembly module"
    };
    let text = Js::String(call.intern_str(message).await?);
    invoke(
        call,
        ctx,
        "CompileError",
        HostArguments::One(text),
        FAILED,
        Js::Undefined,
    )
    .await
}

/// WebAssembly JS API compile-time imports take precedence over the host's
/// import object. Match the same namespace and signatures used at validation.
pub async fn publish<H, J>(
    call: &mut HostCall<'_, J>,
    store: &mut Store<'_, H>,
    view: View<'_>,
    options: Options,
    receiver: ObjectId,
    id: usize,
) -> Result<HostResult, Error>
where
    H: Host,
    J: ExtensionHost,
{
    let ctx = call.context().ok_or(Error::InvalidState)?;
    let hidden = call.object(None).await.map_err(output_fault)?;
    if options.strings || options.namespace.is_some() {
        let strings = field(call, ctx, "strings").await.map_err(output_fault)?;
        for (index, import) in (0..view.imports.len()).zip(view.imports) {
            let module = name(&view, store, import.module).await?;
            let constants = if let Some(key) = options.namespace {
                module.encode_utf16().eq(call
                    .string(key)
                    .map_err(|_| Error::InvalidState)?
                    .iter()
                    .copied())
            } else {
                false
            };
            if !(constants || options.strings && module == "wasm:js-string") {
                continue;
            }
            let key = name(&view, store, import.name).await?;
            let value = if constants {
                Js::String(call.intern_str(key).await.map_err(output_fault)?)
            } else {
                call.own_data(strings, key).await.map_err(output_fault)?
            };
            if value != Js::Undefined {
                let index = u32::try_from(index).map_err(|_| Error::Overflow)?;
                call.define_data(hidden, index, value, HostAttributes::DATA)
                    .await
                    .map_err(output_fault)?;
            }
        }
    }
    let slot = call.object(None).await.map_err(output_fault)?;
    for (key, value) in [
        ("kind", MODULE_BRAND),
        ("id", Js::Number(number(id)?)),
        ("hidden", Js::Object(hidden)),
    ] {
        call.define_data(slot, key, value, HostAttributes::FIXED)
            .await
            .map_err(output_fault)?;
    }
    let slots = field(call, ctx, "slots").await.map_err(output_fault)?;
    call.map_set(slots, Js::Object(receiver), Js::Object(slot))
        .await
        .map_err(output_fault)?;
    Ok(HostResult::Return(Js::Object(receiver)))
}
