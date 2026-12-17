"""Collect license texts from the browser bundle's configured dependencies."""

load("@rules_license//rules:providers.bzl", "LicenseInfo")
load("@rules_rust//rust:defs.bzl", "rust_common")
load(":web.bzl", "BrowserBundleInfo")

_LicensesInfo = provider("Licenses of bundled code and generated data.", fields = ["licenses"])

# Follow embedded data and libraries, not the tools that build or validate them.
_BUNDLE_EDGES = ["engine", "srcs", "deps", "lib", "compile_data"]

def _missing_license(label, reason = "declare a rules_license license in package_metadata; wrap raw assets in a licensed filegroup"):
    fail("missing license metadata for %s: %s" % (label, reason))

def _licenses(deps):
    licenses = [dep[LicenseInfo] for dep in deps if LicenseInfo in dep]
    for license in licenses:
        if not license.license_kinds:
            _missing_license(license.label, "declare an SPDX license_kind")
    return licenses

def _check_source(src, licenses):
    # A license for one upstream cannot cover a second upstream added to
    # the same generator. Check the file owner, even through an alias.
    repo = src.owner.repo_name
    if repo:
        if not any([lic.license_text.owner.repo_name == repo for lic in licenses]):
            _missing_license(src.owner, "expected license text from the same external repository")
    elif any([part in ["vendor", "external"] for part in src.short_path.split("/")[:-1]]):
        if not any([lic.license_text.dirname == src.dirname for lic in licenses]):
            _missing_license(src.owner, "expected license text beside the vendored file")

def _cargo_crate(label, kind):
    return bool(label.repo_name) and kind in ["rust_library", "rust_proc_macro"]

def _license_edges(ctx):
    # Cargo metadata covers the crate's own sources and compile_data glob.
    if _cargo_crate(ctx.rule.label, ctx.rule.qualified_kind.rule_name):
        return ["deps"]
    return _BUNDLE_EDGES

def _licenses_impl(target, ctx):
    if ctx.rule.kind == "cargo_build_script":
        return []
    direct = _licenses(ctx.rule.attr.package_metadata)
    cargo = _cargo_crate(ctx.label, ctx.rule.kind)
    if cargo:
        # rules_rs owns package_metadata. Supplemental notices travel in data.
        direct.extend(_licenses(ctx.rule.attr.data))
    elif not direct:
        _missing_license(ctx.label)

    transitive = []
    for attr in (["deps"] if cargo else _BUNDLE_EDGES):
        deps = getattr(ctx.rule.attr, attr, [])
        for dep in (deps if type(deps) == "list" else [deps]):
            if _LicensesInfo in dep:
                transitive.append(dep[_LicensesInfo].licenses)
            elif cargo and rust_common.dep_info not in dep:
                # Cargo build scripts run on the host, not in the browser.
                continue
            elif attr == "srcs" and BrowserBundleInfo not in target:
                for src in dep.files.to_list():
                    _check_source(src, direct)
            else:
                _missing_license(dep.label)
    return [_LicensesInfo(licenses = depset(direct, transitive = transitive))]

_licenses_aspect = aspect(
    implementation = _licenses_impl,
    attr_aspects = _license_edges,
    apply_to_generating_rules = True,
)

_RustInfo = provider("Rust crates and source-built standard library.", fields = ["crates", "repo", "licenses"])

def _checked_crates(target):
    # Native linker inputs have no Cargo manifest. Don't silently omit them
    # from either the engine or the source-built standard library.
    deps = target[rust_common.dep_info]
    for link in deps.transitive_noncrates.to_list():
        _missing_license(link.owner, "unsupported native linker input to %s" % target.label)
    return deps.transitive_crates

def _rust_impl(target, ctx):
    if BrowserBundleInfo in target:
        return [ctx.rule.attr.engine[0][_RustInfo]]
    if rust_common.dep_info in target:
        crates = _checked_crates(target)
        std = ctx.rule.toolchains[rust_common.toolchain_type][_RustInfo]
        return [_RustInfo(
            crates = depset(transitive = [crates, std.crates]),
            repo = std.repo,
            licenses = std.licenses,
        )]
    if hasattr(ctx.rule.attr, "rust_std"):
        std = ctx.rule.attr.rust_std[_RustInfo]
        licenses = std.licenses + _licenses(ctx.rule.attr.package_metadata)
        if platform_common.ToolchainInfo in target and not licenses:
            _missing_license(ctx.rule.attr.rust_std.label)
        return [_RustInfo(crates = std.crates, repo = std.repo, licenses = licenses)]
    if rust_common.stdlib_info in target:
        (src,) = ctx.rule.attr.srcs
        return [src[_RustInfo]]
    if not hasattr(ctx.rule.attr, "crates"):
        return []

    # rules_rs builds std under a bootstrap transition. Collect its actual
    # crate inputs here, before the sysroot exposes only the compiled rlibs.
    roots = ctx.rule.attr.crates
    return [_RustInfo(
        crates = depset(
            direct = [dep[rust_common.crate_info] for dep in roots],
            transitive = [_checked_crates(dep) for dep in roots],
        ),
        repo = ctx.label.repo_name,
        licenses = [],
    )]

_rust_aspect = aspect(
    implementation = _rust_impl,
    attr_aspects = ["engine", "rust_std", "srcs"],
    toolchains_aspects = [str(rust_common.toolchain_type)],
)

_CARGO_TEXTS = {
    "LICENSE-MIT": "MIT",
    "LICENSE-MIT.md": "MIT",
    "LICENSE-UNICODE": "Unicode-3.0",
    "NOTICE": None,
}

def _write_notices(ctx):
    out = ctx.actions.declare_file(ctx.label.name + "_assets/NOTICES.txt")
    args = ctx.actions.args()
    args.add(out)
    bundle = ctx.attr.bundle
    project_notice = bundle[BrowserBundleInfo].project_notice
    args.add(project_notice)
    inputs = [project_notice]

    rust = bundle[_RustInfo]
    licenses = depset(transitive = [bundle[_LicensesInfo].licenses, ctx.attr.conformance[_LicensesInfo].licenses])
    for license in licenses.to_list() + rust.licenses:
        # rules_license lists only the applicable kinds, not alternatives.
        spdx = " AND ".join([kind.name for kind in license.license_kinds])
        inputs.append(license.license_text)
        args.add_all(["--notice", license.package_name, spdx, license.license_text])

    std_texts = {}
    for crate in rust.crates.to_list():
        if not crate.owner.repo_name or crate.type == "proc-macro":
            continue
        if crate.owner.repo_name == rust.repo and crate.owner.package.startswith("src/library/"):
            # Some std components (e.g. libm) compile as modules of another
            # crate. Their license files travel with those source trees.
            for f in crate.compile_data.to_list():
                if f.basename in _CARGO_TEXTS or f.basename == "LICENSE.txt":
                    std_texts[f] = "Rust " + f.dirname.rpartition("/")[2]
            continue

        # rules_rs derives the CARGO_PKG_* fields from the crate's manifest.
        metadata = [f for f in crate.rustc_env_files if f.basename == "cargo_toml_env_vars.env"]
        if len(metadata) != 1:
            fail("missing Cargo metadata for %s" % crate.owner)
        texts = [
            f
            for f in crate.compile_data.to_list()
            if f.dirname == metadata[0].dirname and f.basename in _CARGO_TEXTS
        ]
        inputs.extend(metadata + texts)
        args.add("--crate")
        args.add_all(metadata + texts)

    for text, title in std_texts.items():
        spdx = _CARGO_TEXTS.get(text.basename)

        # libm's manifest declares MIT but its filename is unqualified.
        if text.path.endswith("/src/library/compiler-builtins/libm/LICENSE.txt"):
            spdx = "MIT"
        if not spdx:
            _missing_license(text.owner, "review the license for %s" % text.path)
        inputs.append(text)
        args.add_all(["--notice", title, spdx, text])

    ctx.actions.run(
        executable = ctx.executable._writer,
        arguments = [args],
        inputs = inputs,
        outputs = [out],
        mnemonic = "BrowserNotices",
    )
    return out

def _browser_site_impl(ctx):
    # Publish exactly the inputs covered by the notice, plus the notice.
    notices = _write_notices(ctx)
    site = ctx.actions.declare_directory(ctx.label.name)
    inputs = ctx.files.bundle + [ctx.file.conformance, notices]
    args = ctx.actions.args()
    args.add(site.path)

    # Only final assembly needs the commit. The status file isn't a site asset.
    args.add(ctx.info_file)
    args.add_all(inputs)
    ctx.actions.run(
        executable = ctx.executable._assemble,
        arguments = [args],
        inputs = inputs + [ctx.info_file],
        outputs = [site],
        mnemonic = "BrowserSite",
    )
    return [
        DefaultInfo(files = depset([site])),
        OutputGroupInfo(notices = depset([notices])),
    ]

browser_site = rule(
    implementation = _browser_site_impl,
    attrs = {
        "bundle": attr.label(mandatory = True, providers = [BrowserBundleInfo], aspects = [_licenses_aspect, _rust_aspect]),
        "conformance": attr.label(mandatory = True, allow_single_file = [".json"], aspects = [_licenses_aspect]),
        "_assemble": attr.label(default = "//build/web:assemble_site", cfg = "exec", executable = True),
        "_writer": attr.label(default = "//build/web:write_notices", cfg = "exec", executable = True),
    },
)

def _native_link_fixture_impl(ctx):
    # Exercise the real aspect without needing a C++ toolchain for Wasm.
    return [rust_common.dep_info(
        transitive_crates = depset(),
        transitive_noncrates = depset([struct(owner = ctx.attr.owner.label)]),
    )]

native_link_fixture = rule(
    implementation = _native_link_fixture_impl,
    attrs = {"owner": attr.label(mandatory = True)},
)

def _missing_license_test_impl(ctx):
    (target,) = ctx.attr.subject
    errors = []
    if AnalysisFailureInfo in target:
        errors = [cause.message for cause in target[AnalysisFailureInfo].causes.to_list()]
    expected = "missing license metadata for %s:" % ctx.attr.missing.label
    return [AnalysisTestResultInfo(
        success = any([expected in error for error in errors]),
        message = "expected %s, got %s" % (expected, errors),
    )]

missing_license_test = rule(
    implementation = _missing_license_test_impl,
    analysis_test = True,
    attrs = {
        "missing": attr.label(mandatory = True, allow_files = True),
        "subject": attr.label(
            mandatory = True,
            allow_files = True,
            aspects = [_licenses_aspect, _rust_aspect],
            cfg = analysis_test_transition(settings = {"//command_line_option:allow_analysis_failures": "True"}),
        ),
    },
)
