"""Define a reusable plan for bazel test --run_under."""

load("//build:inventory.bzl", "rust_inventory")

def _plan_impl(ctx):
    if bool(ctx.attr.seed) != (ctx.attr.order == "shuffle"):
        fail("specify a seed exactly when using shuffle order")
    cases = ctx.attr.cases
    if "*" in cases and (cases != ["*"] or ctx.attr.order == "selection"):
        fail("* selects all cases and has no selection order")
    seen = {}
    for case in cases:
        if not case or "," in case or case in seen:
            fail("expected distinct case IDs, got %r" % case)
        seen[case] = True

    plan = ctx.actions.declare_file(ctx.label.name + ".json")
    order = {"shuffle": int(ctx.attr.seed)} if ctx.attr.seed else ctx.attr.order
    ctx.actions.write(plan, json.encode({"cases": cases, "order": order}) + "\n")

    # --run_under adds the plan to the test inputs while the original test
    # target still supplies the runner, its arguments and shard count.
    launcher = ctx.actions.declare_file(ctx.label.name + ".sh")
    ctx.actions.write(launcher, """#!/bin/sh
export JILLCLIMB_BENCH_PLAN="${0%.sh}.json"
if [ "$#" -eq 0 ]; then exec cat "$JILLCLIMB_BENCH_PLAN"; fi
export DIVAN_SORT="${DIVAN_SORT-location}"
exec "$@"
""", is_executable = True)
    return [DefaultInfo(executable = launcher, runfiles = ctx.runfiles(files = [plan]))]

_plan_binary = rule(
    implementation = _plan_impl,
    executable = True,
    attrs = {
        "cases": attr.string_list(),
        "order": attr.string(values = ["inventory", "reverse", "selection", "shuffle"]),
        "seed": attr.string(),
    },
)

def benchmark_plan(name, cases = [], order = "inventory", seed = None, **kwargs):
    """Declare a plan. Run it without arguments to inspect its JSON.

    Args:
      name: Executable target for --run_under.
      cases: Distinct IDs, ["*"] for all, or [] to use BENCH_CASE or suite defaults.
      order: Shard-local case order. Selection order requires explicit IDs.
      seed: Unsigned 64-bit integer, required for shuffle and only for shuffle.
      **kwargs: Common rule attributes such as visibility.
    """
    if seed != None and (type(seed) != "int" or seed < 0 or seed >= (1 << 64)):
        fail("expected an unsigned 64-bit shuffle seed")
    rust_inventory()
    _plan_binary(
        name = name,
        cases = cases,
        order = order,
        # Bazel's attr.int cannot represent a full u64.
        seed = "" if seed == None else str(seed),
        testonly = True,
        **kwargs
    )
