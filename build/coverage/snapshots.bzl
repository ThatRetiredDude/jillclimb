"""Isolate successful restores from migration probes and other corpus tests."""

load("//build:inventory.bzl", "rust_sources")
load("//build/toolchains:coverage.bzl", "CoverageTools")

_MIGRATIONS = ["migrate_realms", "migrate_programs", "historical_regexp_work", "historical_module_work"]

def _profile(ctx, name, suite, filters):
    binary = suite[DefaultInfo].files_to_run.executable
    raw = ctx.actions.declare_file(ctx.label.name + "/" + name + ".profraw")

    # These native tests open fixtures at workspace-relative paths. Supply
    # their data at the execroot, not just below the executable's runfiles.
    ctx.actions.run(
        executable = ctx.executable._action,
        arguments = ["profile", binary.path] + filters,
        env = dict(suite[RunEnvironmentInfo].environment, LLVM_PROFILE_FILE = raw.path),
        inputs = depset([binary], transitive = [suite[DefaultInfo].default_runfiles.files]),
        outputs = [raw],
        mnemonic = "SnapshotProfile",
        progress_message = "Profiling %s for snapshot coverage" % name,
    )
    return raw

def _report(ctx, llvm, sources, name, profiles, binaries, html_dir):
    prefix = ctx.label.name + "/" + name
    data = ctx.actions.declare_file(prefix + ".profdata")
    ctx.actions.run(
        executable = llvm.profdata,
        arguments = ["merge", "-sparse", "--failure-mode", "any", "-o", data.path] + [p.path for p in profiles],
        inputs = depset(profiles, transitive = [llvm.support]),
        outputs = [data],
        mnemonic = "SnapshotMerge",
    )
    objects = [binaries[0].path]
    for binary in binaries[1:]:
        objects.extend(["-object", binary.path])

    # The checker compares both maps in lockstep. Directory traversal order
    # is not stable across separate sandboxes.
    files = objects + sorted([src.path for src in sources])
    profile = ["--instr-profile=" + data.path]
    html = ctx.actions.declare_directory(ctx.label.name + "/" + html_dir)
    ctx.actions.run(
        executable = ctx.executable._action,
        arguments = [
            "html",
            llvm.cov.path,
            html.path,
            "show",
            "--format=html",
            "--show-created-time=false",
            "--show-instantiations=false",
            "--show-branches=count",
        ] + profile + files,
        inputs = depset([llvm.cov, data] + binaries + sources, transitive = [llvm.support]),
        outputs = [html],
        mnemonic = "SnapshotHtml",
    )
    lcov = _export(ctx, llvm, prefix, binaries + sources + [data], profile + files)
    return struct(html = html, lcov = lcov, files = files)

def _export(ctx, llvm, prefix, inputs, args):
    out = ctx.actions.declare_file(prefix + ".lcov")
    mode = "branches" if "jillclimb_branch_coverage" in ctx.features else "lines"
    ctx.actions.run(
        executable = ctx.executable._action,
        arguments = [mode, llvm.cov.path, out.path, "export", "--format=lcov"] + args,
        inputs = depset([llvm.cov] + inputs, transitive = [llvm.support]),
        outputs = [out],
        mnemonic = "SnapshotLcov",
    )
    return out

def _snapshots_impl(ctx):
    if "jillclimb_source_coverage" not in ctx.features:
        fail("use --config=source_coverage or --config=branch_coverage")
    llvm = ctx.attr._llvm[CoverageTools]
    sources = [f for f in rust_sources(ctx.attr.inventory).to_list() if f.path.startswith("jillclimb/runtime/")]
    corpus = ctx.attr.corpus
    binaries = [t[DefaultInfo].files_to_run.executable for t in [corpus, ctx.attr.modules, ctx.attr.web]]
    historical = [
        _profile(ctx, "migrate", corpus, ["--exact"] + _MIGRATIONS),
        _profile(ctx, "modules", ctx.attr.modules, ["--exact", "migrate_shared_import_graph", "restored_adapter_sequence"]),
        _profile(ctx, "web", ctx.attr.web, ["--exact", "upgrade_starter_checkpoint"]),
    ]
    valid = _profile(ctx, "restore", corpus, ["--exact", "restore_only"])
    skip = ["damaged_", "restore_only", "unsupported_locale_mode"] + _MIGRATIONS
    extra = [
        _profile(ctx, "corpus", corpus, ["--skip=" + test for test in skip]),
        _profile(ctx, "private", ctx.attr.modules, ["--exact", "missing_import_graph"]),
    ]

    # A successful restore must not get credit for guest code, re-saving
    # the realm or rejecting a bad input. Only this one profile feeds the gate.
    restore = _report(ctx, llvm, sources, "restore", [valid], binaries[:1], "restore")
    migrations = _report(ctx, llvm, sources, "migrations", historical, binaries, "migrations")
    runtime = _report(ctx, llvm, sources, "runtime", historical + [valid] + extra, binaries, "html")
    outputs = []
    for report in [restore, migrations, runtime]:
        outputs.extend([report.html, report.lcov])
    if "jillclimb_branch_coverage" in ctx.features:
        control = _export(ctx, llvm, ctx.label.name + "/restore-empty", binaries[:1] + sources, ["--empty-profile"] + restore.files)
        result = ctx.actions.declare_file(ctx.label.name + "/restore-check.txt")
        ctx.actions.run(
            executable = ctx.executable._action,
            tools = [ctx.executable._checker],
            arguments = ["check", ctx.executable._checker.path, result.path, ".", restore.lcov.dirname, "--restore"],
            inputs = [restore.lcov, control, ctx.file.review] + sources,
            outputs = [result],
            mnemonic = "CheckSnapshotRestore",
        )
        outputs.extend([control, result])
    return [DefaultInfo(files = depset(outputs))]

snapshot_coverage = rule(
    implementation = _snapshots_impl,
    attrs = {
        "corpus": attr.label(mandatory = True, providers = [RunEnvironmentInfo]),
        "modules": attr.label(mandatory = True, providers = [RunEnvironmentInfo]),
        "web": attr.label(mandatory = True, providers = [RunEnvironmentInfo]),
        "inventory": attr.label(mandatory = True),
        "review": attr.label(mandatory = True, allow_single_file = True),
        "_action": attr.label(default = ":snapshot_action", executable = True, cfg = "exec"),
        "_checker": attr.label(default = "//build/coverage_report", executable = True, cfg = "exec"),
        "_llvm": attr.label(default = "//build/toolchains:coverage_tools", providers = [CoverageTools]),
    },
)
