"""Add the profiling tools to runfiles only for Callgrind builds."""

load("//build:rust.bzl", "host_test")

def benchmark_test(data, env, **kwargs):
    host_test(
        data = data + select({
            "//tests/benchmarks:profile": [
                "//tests/benchmarks:sample",
                "@valgrind//:files",
                "@valgrind//:loader",
            ],
            "//conditions:default": [],
        }),
        env = select({
            "//tests/benchmarks:profile": dict(
                env,
                JILLCLIMB_SAMPLE = "$(rootpath //tests/benchmarks:sample)",
                JILLCLIMB_LOADER = "$(rootpath @valgrind//:loader)",
            ),
            "//conditions:default": env,
        }),
        **kwargs
    )
