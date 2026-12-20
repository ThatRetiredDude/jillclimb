"""Pair fixed and Divan runners with the same suite inputs."""

load("//build:rust.bzl", "host_binary", "host_library", "host_test")
load(":fixtures.bzl", "fixtures")
load(":registry.bzl", "script_index")

_ROOT = "//tests/benchmarks"
_TAGS = ["benchmark", "manual"]

def script_cases(name, compile_data = []):
    """Compile an adapter with its directory index and shared snippets."""
    files = native.glob(["*/**"], exclude = ["shared/**"])
    script_index(
        name = name + "_index",
        testonly = True,
        srcs = files,
        out = "index.rs",
    )
    host_library(
        name = name,
        testonly = True,
        src = "lib.rs",
        compile_data = ["index.rs"] + files + compile_data,
        deps = [_ROOT + "/benchmark_inputs"],
        visibility = [_ROOT + ":__subpackages__"],
    )

def divan_test(**kwargs):
    host_test(
        args = ["--bench"],
        tags = _TAGS,
        target_compatible_with = select({
            "//tests/benchmarks:profile": ["@platforms//:incompatible"],
            "//conditions:default": [],
        }),
        use_libtest_harness = False,
        **kwargs
    )

def benchmark_test(data, env, sample = "//tests/benchmarks:sample", **kwargs):
    host_test(
        data = data + select({
            "//tests/benchmarks:profile": ([] if sample in data else [sample]) + [
                "@valgrind//:files",
                "@valgrind//:loader",
            ],
            "//conditions:default": [],
        }),
        env = select({
            "//tests/benchmarks:profile": dict(
                env,
                JILLCLIMB_SAMPLE = "$(rootpath %s)" % sample,
                JILLCLIMB_LOADER = "$(rootpath @valgrind//:loader)",
            ),
            "//conditions:default": env,
        }),
        **kwargs
    )

def upstream_suite(name, cases, repository, size):
    """Use a pinned upstream driver's inventory with local checks.

    Args:
      name: Fixed benchmark target.
      cases: Label of the script_cases library linked into the generator.
      repository: Pinned repository exporting :files and :manifest.tsv.
      size: Bazel test size for both runners.
    """
    host_binary(
        name = "generate",
        testonly = True,
        src = "generate.rs",
        aliases = {cases: "adapter"},
        deps = [cases, _ROOT + "/benchmark_inputs"],
        tags = ["manual"],
    )
    fixtures(
        name = "inputs",
        testonly = True,
        generator = ":generate",
        data = [repository + "//:files"],
        manifests = [repository + "//:manifest.tsv"],
        tags = ["manual"],
    )
    _runners(name, size, [":inputs"], "$(rootpath :inputs)/manifest.tsv")

def script_suite(name, inputs, size, shard_count = None):
    """Run a case_suite with its declared shard order and defaults."""
    native.alias(
        name = "inputs",
        testonly = True,
        actual = inputs,
        tags = ["manual"],
    )
    native.filegroup(
        name = "manifest",
        testonly = True,
        srcs = [inputs],
        output_group = "manifest",
        tags = ["manual"],
    )
    _runners(name, size, [":inputs", ":manifest"], "$(rootpath :manifest)", shard_count)

def _runners(name, size, data, manifest, shard_count = None):
    entry = dict(
        src = "test.rs",
        data = data,
        env = {"BENCH_MANIFEST": manifest},
        size = size,
        visibility = [_ROOT + ":__pkg__"],
    )
    benchmark_test(
        name = name,
        args = ["--nocapture"],
        shard_count = shard_count,
        tags = _TAGS,
        aliases = {_ROOT: "runner"},
        deps = [_ROOT],
        **entry
    )
    divan = _ROOT + "/script_divan"
    divan_test(
        name = "divan",
        aliases = {divan: "runner"},
        deps = [divan],
        **entry
    )
