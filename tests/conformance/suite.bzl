"""Build a suite with the embedding binary and the reviewed failure list."""

load("//build:rust.bzl", "host_test")
load(":catalog.bzl", "describe")
load(":exceptions.bzl", "correction_ids", "exception_table")
load(":resources.bzl", "SHARD_TAGS")

def _baseline_impl(ctx):
    file = ctx.actions.declare_file(ctx.label.name + ".txt")
    ctx.actions.write(file, "".join([case + "\n" for case in ctx.attr.cases]))
    return [DefaultInfo(files = depset([file]))]

_baseline = rule(
    implementation = _baseline_impl,
    attrs = {"cases": attr.string_list(mandatory = True)},
)

def suite(name, src, count, title = None, paths = {}, data = [], compile_data = [], known_failures = [], proposal_count = 0, exceptions = {}, shards = None, deps = [], mode = None, upstream = True, staging_count = 0, merged_corrections = {}, embedder = "//tests/conformance/embedder"):
    """Check ID uniqueness and the total case count on every shard."""
    baseline = name + "_baseline"
    _baseline(name = baseline, cases = known_failures)
    files = dict(paths, BASELINE = ":" + baseline)
    if embedder:
        files["EMBEDDER"] = embedder
    files["SUITE_EXCEPTIONS"] = exception_table(name, exceptions)
    env = {key: "$(rootpath %s)" % label for key, label in files.items()}
    env.update(SUITE = name, CASE_COUNT = str(count), PROPOSAL_COUNT = str(proposal_count))
    if merged_corrections:
        if staging_count and any([case.startswith("staging/") for case in merged_corrections]):
            fail("staging cases are already outside the required score")
        env["MERGED_CORRECTIONS"] = correction_ids(merged_corrections)
    if mode != None:
        env["SUITE_MODE"] = mode
    if upstream:
        describe(name, title, count, shards or 1, proposal_count, staging = staging_count, merged_corrections = merged_corrections)
    host_test(
        name = name,
        src = src,
        args = ["--nocapture"],
        compile_data = compile_data,
        data = data + files.values(),
        deps = ["//tests/conformance/harness"] + deps,
        env = env,
        size = "large" if count > 100000 else "medium",
        # Only upstream actions run large inventories of supervised requests.
        timeout = "eternal" if upstream else None,
        tags = SHARD_TAGS if upstream else [],
        # Ordered::sharded verifies this count and audits every ID on each shard.
        shard_count = shards,
    )
