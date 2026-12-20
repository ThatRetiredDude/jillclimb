"""Add the profiling tools to runfiles only for Callgrind builds."""

load("//build:rust.bzl", "host_test")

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
