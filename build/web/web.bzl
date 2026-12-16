"""Build the browser bundle, including the optimized Wasm engine."""

BrowserBundleInfo = provider("Source attribution for the browser bundle.", fields = ["project_notice"])

def _wasm64_opt_impl(_settings, _attr):
    return {
        "//command_line_option:compilation_mode": "opt",
        "//command_line_option:platforms": ["@rules_rs//rs/platforms:wasm64-unknown-unknown"],
    }

_wasm64_opt = transition(
    implementation = _wasm64_opt_impl,
    inputs = [],
    outputs = [
        "//command_line_option:compilation_mode",
        "//command_line_option:platforms",
    ],
)

def _browser_bundle_impl(ctx):
    js = ctx.actions.declare_file(ctx.label.name + "/wasm64/engine.js")
    wasm64 = ctx.actions.declare_file(ctx.label.name + "/wasm64/engine_bg.wasm")
    wasm32 = ctx.actions.declare_file(ctx.label.name + "/engine_bg.wasm")

    # Generate bindings against Rust's original ABI before narrowing the
    # memory and table indices for browsers without WebAssembly Memory64.
    ctx.actions.run(
        executable = ctx.file._wasm_bindgen,
        inputs = [ctx.file.engine],
        outputs = [js, wasm64],
        arguments = [
            "--target",
            "web",
            "--no-typescript",
            "--remove-name-section",
            "--out-name",
            "engine",
            "--out-dir",
            js.dirname,
            ctx.file.engine.path,
        ],
        mnemonic = "WasmBindgen",
    )
    ctx.actions.run(
        executable = ctx.file._wasm_opt,
        tools = ctx.files._binaryen_runtime,
        inputs = [wasm64],
        outputs = [wasm32],
        arguments = [wasm64.path, "--memory64-lowering", "-o", wasm32.path],
        mnemonic = "LowerMemory64",
    )
    return [
        DefaultInfo(files = depset(ctx.files.srcs + [js, wasm32])),
        BrowserBundleInfo(project_notice = ctx.file._project_notice),
    ]

browser_bundle = rule(
    implementation = _browser_bundle_impl,
    attrs = {
        "srcs": attr.label_list(allow_files = True),
        "engine": attr.label(mandatory = True, allow_single_file = [".wasm"], cfg = _wasm64_opt),
        "_allowlist_function_transition": attr.label(default = "@bazel_tools//tools/allowlists/function_transition_allowlist"),
        "_binaryen_runtime": attr.label(default = "//build/web:binaryen_runtime", cfg = "exec"),
        "_project_notice": attr.label(default = "//:NOTICE", allow_single_file = True),
        "_wasm_bindgen": attr.label(default = "//build/web:wasm_bindgen", allow_single_file = True, cfg = "exec"),
        "_wasm_opt": attr.label(default = "//build/web:wasm_opt", allow_single_file = True, cfg = "exec"),
    },
)
