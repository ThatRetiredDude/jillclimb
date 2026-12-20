"""Assemble Wasm guests with the same preload slots and URLs as upstream."""

load("//tests/benchmarks:fixtures.bzl", "assemble_case", "case_inputs", "declare_case")

_NOTE = attr.string(mandatory = True)
_SCRIPTS = attr.label_list(allow_files = [".js"], allow_empty = False)
_JS = attr.label(allow_single_file = [".js"], mandatory = True)
_PRELOADS = attr.string_keyed_label_dict(allow_files = True, allow_empty = False)

def _generator(name):
    return attr.label(
        default = Label("//tests/benchmarks/jetstream3/wasm/" + name),
        executable = True,
        cfg = "exec",
    )

def _preloads(ctx):
    entries = []
    for key, target in ctx.attr.preloads.items():
        (file,) = target.files.to_list()
        entries.append((key, file))
    return entries

def _emscripten_impl(ctx):
    inputs = case_inputs()
    check = None
    if ctx.file.exit_status:
        check = dict(call = inputs.path(ctx.file.exit_status), template = inputs.path(ctx.file.check_template))
    recipe = dict(
        scripts = [inputs.path(f) for f in ctx.files.scripts],
        exit_status = check,
        binary = inputs.path(ctx.file.binary),
        note = ctx.attr.note,
    )
    return assemble_case(ctx, recipe, inputs.files)

_emscripten = rule(
    implementation = _emscripten_impl,
    attrs = {
        "scripts": _SCRIPTS,
        "exit_status": attr.label(allow_single_file = [".js"]),
        "check_template": attr.label(allow_single_file = [".in"]),
        "binary": attr.label(allow_single_file = [".wasm", ".wasm.z"], mandatory = True),
        "note": _NOTE,
        "_generator": _generator("classic"),
    },
)

def emscripten_case(name, exit_status, **kwargs):
    """Pass the guest call whose return value needs checking, or None for upstream validation."""
    return declare_case(
        _emscripten,
        name,
        exit_status = exit_status,
        check_template = "shared/check_result.js.in" if exit_status != None else None,
        **kwargs
    )

def _managed_impl(ctx):
    inputs = case_inputs()
    recipe = dict(
        setup = inputs.path(ctx.file.setup),
        preloads = [
            dict(key = key, file = f.basename, path = inputs.path(f))
            for key, f in _preloads(ctx)
        ],
        driver = inputs.path(ctx.file.driver),
        check = inputs.path(ctx.file.check),
        note = ctx.attr.note,
    )
    return assemble_case(ctx, recipe, inputs.files)

_managed = rule(
    implementation = _managed_impl,
    attrs = {
        "preloads": _PRELOADS,
        "setup": attr.label(allow_single_file = [".js"]),
        "driver": _JS,
        "check": _JS,
        "note": _NOTE,
        "_generator": _generator("managed"),
    },
)

def managed_case(name, **kwargs):
    """Serve modules and binary data by basename, in preload order."""
    return declare_case(_managed, name, **kwargs)

def _model_impl(ctx):
    inputs = case_inputs()
    recipe = dict(
        resources = [
            dict(key = key, url = f.owner.name, path = inputs.path(f), exports = ctx.attr.exports.get(key))
            for key, f in _preloads(ctx)
        ],
        scripts = [inputs.path(f) for f in ctx.files.scripts],
        shim = inputs.path(ctx.file.shim),
        check = inputs.path(ctx.file.check),
        note = ctx.attr.note,
    )
    return assemble_case(ctx, recipe, inputs.files)

_model = rule(
    implementation = _model_impl,
    attrs = {
        "preloads": _PRELOADS,
        "scripts": _SCRIPTS,
        "exports": attr.string_dict(),
        "shim": attr.label(allow_single_file = [".in"]),
        "check": _JS,
        "note": _NOTE,
        "_generator": _generator("models"),
    },
)

def model_case(name, resources, modules = {}, shim = None, **kwargs):
    """Preload imported JS bundles first, followed by the model's binary data.

    Args:
        name: Case ID.
        resources: Guest keys mapped to file labels in buffer order.
        modules: Guest keys mapped to (bundle label, export to replace).
        shim: Template with path and body slots for each module.
        **kwargs: Scripts, guest validation and report note.

    Returns:
        Case label for the suite.
    """
    if bool(modules) != bool(shim):
        fail("provide modules and their shim together")
    for key in modules:
        if key in resources:
            fail("duplicate preload key: " + key)
    assets = {k: label for k, (label, _) in modules.items()} | resources
    return declare_case(
        _model,
        name,
        preloads = assets,
        exports = {k: marker for k, (_, marker) in modules.items()},
        shim = shim,
        **kwargs
    )

def dotnet_case(name, framework, setup):
    """Bind the shared ray tracer and export check to one build of .NET."""
    return managed_case(
        name = name,
        setup = setup,
        driver = "@jetstream_managed//:wasm/dotnet/benchmark.js",
        check = "shared/dotnet.raw.js",
        note = "local .NET modules, await the upstream managed task including RayTracer",
        preloads = {
            "dotnetUrl": framework + "dotnet.js",
            "dotnetNativeUrl": framework + "dotnet.native.js",
            "dotnetRuntimeUrl": framework + "dotnet.runtime.js",
            "wasmBinaryUrl": framework + "dotnet.native.wasm",
            "icuCustomUrl": framework + "icudt_CJK.dat",
            "dllCollectionsConcurrentUrl": framework + "System.Collections.Concurrent.wasm",
            "dllCollectionsUrl": framework + "System.Collections.wasm",
            "dllComponentModelPrimitivesUrl": framework + "System.ComponentModel.Primitives.wasm",
            "dllComponentModelTypeConverterUrl": framework + "System.ComponentModel.TypeConverter.wasm",
            "dllDrawingPrimitivesUrl": framework + "System.Drawing.Primitives.wasm",
            "dllDrawingUrl": framework + "System.Drawing.wasm",
            "dllIOPipelinesUrl": framework + "System.IO.Pipelines.wasm",
            "dllLinqUrl": framework + "System.Linq.wasm",
            "dllMemoryUrl": framework + "System.Memory.wasm",
            "dllObjectModelUrl": framework + "System.ObjectModel.wasm",
            "dllPrivateCorelibUrl": framework + "System.Private.CoreLib.wasm",
            "dllRuntimeInteropServicesJavaScriptUrl": framework + "System.Runtime.InteropServices.JavaScript.wasm",
            "dllTextEncodingsWebUrl": framework + "System.Text.Encodings.Web.wasm",
            "dllTextJsonUrl": framework + "System.Text.Json.wasm",
            "dllAppUrl": framework + "dotnet.wasm",
        },
    )
