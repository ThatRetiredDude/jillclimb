//! Install the namespace in a fresh realm and capture the original intrinsics.
//! No guest gets a reference to a private method or its context.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{
    ExtensionHost, HostAttributes as Attr, NativeCall, ObjectId, OutputError, Value as Js,
};
use jillclimb_extension_execution as execution;
use jillclimb_extension_interface as interface;
use jillclimb_extension_items as items;
use jillclimb_extension_module as module;
use jillclimb_extension_namespace as namespace;
use jillclimb_extension_operands::field;
use jillclimb_extension_options as options;
use jillclimb_extension_resources as resources;
use jillclimb_extension_strings as strings;
use jillclimb_extension_values as values;
pub async fn capture<J>(call: &mut NativeCall<'_, J>) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    let ctx = call.object(None).await?;
    let global = call.global()?;
    for key in [
        "Object",
        "TypeError",
        "Error",
        "Array",
        "Int32Array",
        "Promise",
    ] {
        let intrinsic = field(call, global, key).await?;
        call.put(ctx, key, Js::Object(intrinsic)).await?;
    }
    for (owner, key, name) in [
        ("Object", "prototype", "objectPrototype"),
        ("Error", "prototype", "errorPrototype"),
        ("Function", "prototype", "functionPrototype"),
        ("Object", "setPrototypeOf", "setPrototypeOf"),
        ("Object", "groupBy", "groupBy"),
        ("Object", "values", "values"),
        ("Reflect", "get", "get"),
        ("Reflect", "apply", "apply"),
        ("Math", "trunc", "trunc"),
        ("Math", "max", "toNumber"),
        ("BigInt", "asIntN", "asIntN"),
        ("Atomics", "notify", "notify"),
        ("Symbol", "iterator", "iterator"),
        ("Symbol", "toStringTag", "tagSymbol"),
        ("Promise", "resolve", "resolve"),
        ("Promise", "reject", "reject"),
    ] {
        let base = field(call, global, owner).await?;
        let value = call.own_data(base, key).await?;
        call.put(ctx, name, value).await?;
    }
    for (owner, key, name) in [
        ("String", "concat", "concat"),
        ("String", "toWellFormed", "toWellFormed"),
        ("Promise", "then", "enqueue"),
    ] {
        let base = field(call, global, owner).await?;
        let proto = field(call, base, "prototype").await?;
        let value = field(call, proto, key).await?;
        call.put(ctx, name, Js::Object(value)).await?;
    }
    // Promise.prototype.then cannot consult a guest-supplied species here.
    let ready = call.ready_promise().await?;
    call.define_data(ready, "constructor", Js::Undefined, Attr::FIXED)
        .await?;
    call.put(ctx, "ready", Js::Object(ready)).await?;
    for key in [
        "cached",
        "externs",
        "memories",
        "definitions",
        "callbacks",
        "empty",
    ] {
        let length = if key == "callbacks" { 1.0 } else { 0.0 };
        let dict = call.state(&[("length", Js::Number(length))]).await?;
        call.put(ctx, key, Js::Object(dict)).await?;
    }
    for key in ["slots", "fallbacks"] {
        let map = call.private_map(true).await?;
        call.put(ctx, key, Js::Object(map)).await?;
    }
    let items = call.method("items", 2, ctx, items::ID, false).await?;
    call.put(ctx, "items", Js::Object(items)).await?;
    // This trap needs no private context. Reuse it as the grant's native
    // method without keeping the namespace or its externrefs alive.
    let deny = Js::Object(call.initializer_method(values::DENY).await?);
    // Non-callable write traps cause GetMethod to throw in the caller's realm.
    let opaque = call
        .state(&[
            ("set", Js::Boolean(false)),
            ("deleteProperty", Js::Boolean(false)),
            ("setPrototypeOf", deny),
            ("preventExtensions", deny),
        ])
        .await?;
    call.put(ctx, "opaque", Js::Object(opaque)).await?;
    strings::install(call, ctx, global).await?;
    Ok(ctx)
}

pub async fn namespace_object<J>(
    call: &mut NativeCall<'_, J>,
    ctx: ObjectId,
) -> Result<ObjectId, OutputError>
where
    J: ExtensionHost,
{
    interface::install(call, ctx).await?;
    let options = options::install(call, ctx).await?;
    call.put(ctx, "options", Js::Object(options)).await?;
    let methods = module::install(call, ctx).await?;
    let ctor = field(call, methods, "Module").await?;
    call.put(ctx, "Module", Js::Object(ctor)).await?;
    let proto = interface::constructor(call, ctx, "Instance", execution::INSTANCE, 1).await?;
    let getter = field(call, methods, "exportsGetter").await?;
    call.define_accessor(proto, "exports", getter, None).await?;
    resources::install(call, ctx).await?;
    let functions = namespace::install(call, ctx).await?;
    let api = call.record(&[]).await?;
    let tag = field(call, functions, "getTag").await?;
    call.define_accessor(api, "JSTag", tag, None).await?;
    for (source, name) in [
        (methods, "validate"),
        (functions, "compile"),
        (functions, "instantiate"),
    ] {
        let f = field(call, source, name).await?;
        call.define_data(api, name, Js::Object(f), Attr::DATA)
            .await?;
    }
    let Js::Symbol(key) = call.own_data(ctx, "tagSymbol").await? else {
        return Err(OutputError);
    };
    let attrs = Attr {
        writable: false,
        ..Attr::PROPERTY
    };
    let name = Js::String(call.intern_str("WebAssembly").await?);
    call.define_data(api, key, name, attrs).await?;
    for name in ["CompileError", "LinkError", "RuntimeError"] {
        let ctor = field(call, ctx, name).await?;
        call.define_data(api, name, Js::Object(ctor), Attr::PROPERTY)
            .await?;
    }
    for (name, label) in [
        ("Module", "WebAssembly.Module"),
        ("Instance", "WebAssembly.Instance"),
        ("Global", "WebAssembly.Global"),
        ("Table", "WebAssembly.Table"),
        ("Memory", "WebAssembly.Memory"),
        ("Tag", "WebAssembly.Tag"),
        ("Exception", "WebAssembly.Exception"),
    ] {
        let ctor = field(call, ctx, name).await?;
        call.define_data(api, name, Js::Object(ctor), Attr::PROPERTY)
            .await?;
        let proto = field(call, ctor, "prototype").await?;
        let label = Js::String(call.intern_str(label).await?);
        call.define_data(proto, key, label, attrs).await?;
    }
    Ok(api)
}
