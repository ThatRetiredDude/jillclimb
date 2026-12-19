"""Compile external Rust clients with the toolchain and libraries under test."""

load("@rules_rust//rust:defs.bzl", "rust_common")
load("//build:rust.bzl", "host_test")

def _compiler_impl(ctx):
    tc = ctx.toolchains[rust_common.toolchain_type]
    args = [
        tc.rustc.short_path,
        "--sysroot=" + tc.sysroot_anchor.short_path.rpartition("/")[0],
        "--target=" + tc.target_triple.str,
    ]
    args.extend(tc.extra_rustc_flags)
    direct = []
    transitive = []
    for dep in ctx.attr.deps:
        crate = dep[rust_common.crate_info]
        metadata = crate.metadata or crate.output
        direct.append(metadata)
        args.append("--extern=" + crate.name + "=" + metadata.short_path)
        transitive.append(dep[rust_common.dep_info].transitive_metadata_outputs)

    libs = depset(direct, transitive = transitive)
    dirs = {lib.short_path.rpartition("/")[0]: True for lib in libs.to_list()}
    args.extend(["-Ldependency=" + directory for directory in sorted(dirs)])
    out = ctx.actions.declare_file(ctx.label.name + ".args")
    ctx.actions.write(out, "\n".join(args))
    return [DefaultInfo(
        files = depset([out]),
        runfiles = ctx.runfiles(transitive_files = depset([out], transitive = [libs, tc.all_files])),
    )]

_compiler = rule(
    implementation = _compiler_impl,
    attrs = {"deps": attr.label_list(providers = [rust_common.crate_info, rust_common.dep_info])},
    toolchains = [rust_common.toolchain_type],
)

def compile_fail_test(name, src, deps):
    compiler = name + "_compiler"
    _compiler(name = compiler, testonly = True, deps = deps)
    host_test(
        name = name,
        src = src,
        compile_data = native.glob([src.removesuffix(".rs") + "_cases/*.rs"], allow_empty = False),
        deps = ["//build/compile_fail"],
        data = [":" + compiler],
        env = {"RUST_CLIENT_ARGS": "$(rootpath :%s)" % compiler},
    )
