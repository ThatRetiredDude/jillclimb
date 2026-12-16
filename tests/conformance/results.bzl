"""Declared strict results for builds, using the same executables as bazel test."""

load(":resources.bzl", "upstream_resources")

def _opt_impl(_settings, _attr):
    return {"//command_line_option:compilation_mode": "opt"}

_opt = transition(
    implementation = _opt_impl,
    inputs = [],
    outputs = ["//command_line_option:compilation_mode"],
)

def _suite_results_impl(ctx):
    suite = ctx.attr.suite
    runner = suite[DefaultInfo].files_to_run
    outputs = []
    for index in range(ctx.attr.shards):
        out = ctx.actions.declare_directory("%s.%d" % (suite.label.name, index))
        outputs.append(out)
        env = dict(suite[RunEnvironmentInfo].environment, JILLCLIMB_STRICT = "1", USER = "sandbox")
        if ctx.attr.shards > 1:
            env.update(TEST_TOTAL_SHARDS = str(ctx.attr.shards), TEST_SHARD_INDEX = str(index))
        ctx.actions.run(
            executable = ctx.executable._run,
            tools = [runner],
            arguments = [runner.executable.path, ctx.workspace_name, out.path] + ctx.attr.count_files,
            env = env,
            outputs = [out],
            mnemonic = "ConformanceShard",
            progress_message = "Checking %s (shard %d/%d)" % (suite.label.name, index + 1, ctx.attr.shards),
            resource_set = upstream_resources(ctx.attr.lanes).resource_set,
        )
    return [DefaultInfo(files = depset(outputs))]

suite_results = rule(
    implementation = _suite_results_impl,
    cfg = _opt,
    attrs = {
        "suite": attr.label(mandatory = True, providers = [RunEnvironmentInfo]),
        "shards": attr.int(mandatory = True),
        "lanes": attr.int(mandatory = True),
        "count_files": attr.string_list(),
        "_run": attr.label(default = "//tests/conformance:run_shard.sh", allow_single_file = True, executable = True, cfg = "exec"),
        "_allowlist_function_transition": attr.label(default = "@bazel_tools//tools/allowlists/function_transition_allowlist"),
    },
)

def _conformance_report_impl(ctx):
    out = ctx.actions.declare_file("conformance.json")
    args = ctx.actions.args()
    args.add(out)
    args.add(ctx.info_file)
    args.add(ctx.version_file)
    args.add_all(ctx.files.results, expand_directories = False)
    ctx.actions.run(
        executable = ctx.executable._aggregate,
        arguments = [args],
        inputs = ctx.files.results + [ctx.info_file, ctx.version_file],
        outputs = [out],
        mnemonic = "ConformanceReport",
    )
    return [DefaultInfo(files = depset([out]))]

conformance_report = rule(
    implementation = _conformance_report_impl,
    attrs = {
        "results": attr.label_list(mandatory = True),
        "_aggregate": attr.label(default = "//tests/conformance/report:aggregate", executable = True, cfg = "exec"),
    },
)
