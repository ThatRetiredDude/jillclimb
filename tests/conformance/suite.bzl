"""Build a suite with the embedding binary and the reviewed failure list."""

load("//build:rust.bzl", "host_test")
load(":known_failures.bzl", "KNOWN_FAILURES")

def _baseline_impl(ctx):
    file = ctx.actions.declare_file(ctx.label.name + ".txt")
    ctx.actions.write(file, "".join([case + "\n" for case in ctx.attr.cases]))
    return [DefaultInfo(files = depset([file]))]

_baseline = rule(
    implementation = _baseline_impl,
    attrs = {"cases": attr.string_list(mandatory = True)},
)

def suite(name, src, count, digest, paths = {}, data = [], compile_data = [], known_failures = None):
    """Run every case, checking the complete ID inventory even in strict mode."""
    baseline = name + "_baseline"
    if known_failures == None:
        known_failures = KNOWN_FAILURES[name]
    _baseline(name = baseline, cases = known_failures)
    files = dict(paths, EMBEDDER = "//tests/conformance/embedder", BASELINE = ":" + baseline)
    env = {key: "$(rootpath %s)" % label for key, label in files.items()}
    env.update(SUITE = name, CASE_COUNT = str(count), CASE_DIGEST = digest)
    shards = {"normalization": 4, "promises": 4, "test262": 16}.get(name)
    host_test(
        name = name,
        src = src,
        args = ["--nocapture"],
        compile_data = compile_data,
        data = data + files.values(),
        deps = ["//tests/conformance/harness"] + (["//tests/conformance/support"] if name == "test262" else []),
        env = env,
        size = "large" if count > 100000 else "medium",
        # Unoptimized workers can spend minutes per shard building Unicode
        # character sets now that execution fuel is unlimited.
        timeout = "eternal" if name == "test262" else None,
        # Each ordered test action runs four interpreter processes.
        tags = ["cpu:4"] if shards else None,
        # Ordered::sharded verifies this count and audits every ID on each shard.
        shard_count = shards,
    )
