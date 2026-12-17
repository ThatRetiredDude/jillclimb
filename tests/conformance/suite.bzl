"""Build a suite with the embedding binary and the reviewed failure list."""

load("//build:rust.bzl", "host_test")
load(":catalog.bzl", "describe")
load(":exceptions.bzl", "correction_ids", "exception_table")
load(":resources.bzl", "upstream_resources")

def _baseline_impl(ctx):
    file = ctx.actions.declare_file(ctx.label.name + ".txt")
    ctx.actions.write(file, "".join([case + "\n" for case in ctx.attr.cases]))
    return [DefaultInfo(files = depset([file]))]

_baseline = rule(
    implementation = _baseline_impl,
    attrs = {"cases": attr.string_list(mandatory = True)},
)

def suite(name, src, count, digest, title = None, paths = {}, data = [], compile_data = [], known_failures = [], proposal_inventory = None, exceptions = {}, shards = None, deps = [], mode = None, upstream = True, staging_count = 0, merged_corrections = {}):
    """Run every case, checking the complete ID inventory even in strict mode."""
    baseline = name + "_baseline"
    _baseline(name = baseline, cases = known_failures)
    files = dict(paths, EMBEDDER = "//tests/conformance/embedder", BASELINE = ":" + baseline)
    files["SUITE_EXCEPTIONS"] = exception_table(name, exceptions)
    env = {key: "$(rootpath %s)" % label for key, label in files.items()}
    env.update(SUITE = name, CASE_COUNT = str(count), CASE_DIGEST = digest)
    if merged_corrections:
        if staging_count and any([case.startswith("staging/") for case in merged_corrections]):
            fail("staging cases are already outside the required score")
        env["MERGED_CORRECTIONS"] = correction_ids(merged_corrections)
    if mode != None:
        env["SUITE_MODE"] = mode
    if proposal_inventory != None:
        env["PROPOSAL_INVENTORY"] = "%d:%s" % proposal_inventory
    tags = ["cpu:4"] if shards else []
    if upstream:
        lanes = 4 if shards else 1
        describe(name, title, count, shards or 1, proposal_inventory[0] if proposal_inventory else 0, lanes = lanes, staging = staging_count, merged_corrections = merged_corrections)
        resources = upstream_resources(lanes)
        data = data + resources.data
        env.update(resources.env)
        tags.extend(resources.tags)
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
        tags = tags,
        # Ordered::sharded verifies this count and audits every ID on each shard.
        shard_count = shards,
    )
