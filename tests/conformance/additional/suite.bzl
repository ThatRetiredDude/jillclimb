"""Independent accounting for supplemental test profiles."""

load("//build:rust.bzl", "host_test")
load("//tests/conformance:catalog.bzl", "describe")
load("//tests/conformance:exceptions.bzl", "correction_ids", "exception_table")
load("//tests/conformance:resources.bzl", "upstream_resources")

def _case_list_impl(ctx):
    for entry in ctx.attr.entries:
        if not entry or "\n" in entry or "\r" in entry or "\t" in entry:
            fail("invalid case list entry %r" % entry)
    output = ctx.actions.declare_file(ctx.label.name + ".txt")
    ctx.actions.write(output, "".join([entry + "\n" for entry in ctx.attr.entries]))
    return [DefaultInfo(files = depset([output]))]

_case_list = rule(
    implementation = _case_list_impl,
    attrs = {"entries": attr.string_list(mandatory = True)},
)

def _strict_test_impl(ctx):
    binary = ctx.attr.normal[DefaultInfo]
    run = ctx.attr.normal[RunEnvironmentInfo]
    ctx.actions.symlink(
        output = ctx.outputs.executable,
        target_file = binary.files_to_run.executable,
        is_executable = True,
    )
    return [
        DefaultInfo(executable = ctx.outputs.executable, runfiles = binary.default_runfiles),
        RunEnvironmentInfo(environment = dict(run.environment, ADDITIONAL_STRICT = "1")),
    ]

# Both TestRunner actions execute the very same instrumentable host binary.
_strict_test = rule(
    implementation = _strict_test_impl,
    test = True,
    attrs = {"normal": attr.label(mandatory = True)},
)

def additional_suite(name, src, title, fixtures, count, digest, known_failures = [], shards = 1, size = "large", paths = {}, data = [], compile_data = [], deps = [], exceptions = {}, implementation_details = [], merged_corrections = {}):
    """Require the same ordered inventory, fixtures and failures in both modes.

    Pin the count and SHA-256 of all ordered, LF-terminated UTF-8 IDs,
    including ungraded cases. New profiles expect every case to pass unless
    its exact ID appears in known_failures or another declaration.

    Use implementation_details for cases that depend on engine-specific
    diagnostics, including substrings and printed transcripts. List the exact
    ID of the smallest graded unit (LibJS callback, Boa sequence or script).
    Keep error types, user messages and standard formatting graded. If a case
    mixes these checks with wording, cover the portable behavior separately
    in //tests/suites/error_conditions.
    """
    if shards < 1 or shards > count:
        fail("invalid profile shards or count")
    describe(name + "_strict", title, count, shards, implementation_details = implementation_details, merged_corrections = merged_corrections)
    if len(digest) != 64 or [c for c in digest.elems() if c not in "0123456789abcdef"]:
        fail("expected lowercase SHA-256 of ordered LF-terminated IDs")
    if type(known_failures) == "string":
        baseline = known_failures
    else:
        _case_list(name = name + "_baseline", entries = known_failures)
        baseline = ":" + name + "_baseline"

    _case_list(name = name + "_implementation_details", entries = implementation_details)
    repo = fixtures + "//:"
    files = {"BASELINE": baseline, "UPSTREAM": repo + "manifest.tsv"}
    files["IMPLEMENTATION_DETAILS"] = ":" + name + "_implementation_details"
    files["SUITE_EXCEPTIONS"] = exception_table(name, exceptions)
    resources = upstream_resources(1)
    env = {
        "CASE_COUNT": str(count),
        "CASE_DIGEST": digest,
        "CASE_SHARDS": str(shards),
        "SUITE": name,
        "JILLCLIMB_TEST_PROGRAM": "PROFILE_WORKER",
        "PROFILE_WORKER": native.package_name() + "/" + name,
    }
    env.update(resources.env)
    if merged_corrections:
        env["MERGED_CORRECTIONS"] = correction_ids(merged_corrections)
    for key in paths:
        if key in files or key in env or key in ["ADDITIONAL_STRICT", "JILLCLIMB_STRICT", "JILLCLIMB_PROFILE_FIRST"] or key.startswith("TEST_"):
            fail("reserved suite environment variable %s" % key)
    files.update(paths)
    env.update({key: "$(rootpath %s)" % label for key, label in files.items()})
    common = {
        "args": ["--nocapture"],
        "size": size,
        "timeout": "eternal",
        "shard_count": shards if shards > 1 else None,
        "visibility": ["//tests/conformance/additional:__pkg__"],
    }
    host_test(
        name = name,
        src = src,
        data = data + files.values() + [repo + "files"] + resources.data,
        compile_data = compile_data,
        deps = deps + ["//tests/conformance/additional/observations", "//tests/conformance/additional/subject"],
        env = dict(env, ADDITIONAL_STRICT = "0"),
        tags = resources.tags,
        **common
    )
    _strict_test(
        name = name + "_strict",
        normal = ":" + name,
        tags = resources.tags + ["manual"],
        **common
    )
