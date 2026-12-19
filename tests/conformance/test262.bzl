"""Schedule one action per Test262 execution. Storage pages are not scheduling units."""

load(":resources.bzl", "shard_resources")
load(":test262_times.bzl", "SLOW_MS", "TIMED_INVENTORY")

# Bound the working set of the input writer without one copy of every helper
# per test. Change this independently of the number of Bazel jobs.
_PAGE = 256
_Plan = provider(fields = ["pages", "count"])

def _plan(ctx):
    inventory = ctx.actions.declare_directory(ctx.label.name + ".inventory")
    pages = [ctx.actions.declare_file(ctx.label.name + ".pages/%d" % n) for n in range((ctx.attr.count + _PAGE - 1) // _PAGE)]
    args = ctx.actions.args()
    args.add(ctx.file.license_file)
    args.add(inventory.path)
    args.add(ctx.attr.count)
    args.add(_PAGE)
    args.add_all(pages)
    ctx.actions.run(
        mnemonic = "Test262Plan",
        env = {"TEST262_RUN": ctx.var.get("TEST262_RUN", "")},
        executable = ctx.executable.prepare,
        inputs = depset([ctx.file.license_file], transitive = [ctx.attr.corpus[DefaultInfo].files]),
        outputs = [inventory] + pages,
        arguments = [args],
        resource_set = shard_resources,
    )
    return [
        DefaultInfo(files = depset([inventory])),
        _Plan(pages = pages, count = ctx.attr.count),
    ]

case_plan = rule(
    implementation = _plan,
    attrs = {
        "prepare": attr.label(executable = True, cfg = "target", mandatory = True),
        "corpus": attr.label(mandatory = True),
        "license_file": attr.label(allow_single_file = True, mandatory = True),
        "count": attr.int(mandatory = True),
    },
)

def _cases(ctx):
    plan = ctx.attr.plan[_Plan]
    runner = ctx.executable._runner
    embedder = ctx.executable._embedder
    env = {"EMBEDDER": embedder.path, "TEST262_RUN": ctx.var.get("TEST262_RUN", "")}
    replies = []
    for ordinal in range(plan.count):
        page = plan.pages[ordinal // _PAGE]
        reply = ctx.actions.declare_file(ctx.label.name + ".replies/%d" % ordinal)
        args = ctx.actions.args()
        args.add(page)
        args.add(ordinal % _PAGE)
        args.add(ordinal)
        args.add(reply)
        args.set_param_file_format("multiline")
        args.use_param_file("@%s", use_always = True)
        ctx.actions.run(
            executable = runner,
            tools = [embedder],
            inputs = [page],
            outputs = [reply],
            arguments = [args],
            mnemonic = "Test262Case",
            env = env,
            execution_requirements = {
                "requires-worker-protocol": "json",
                "supports-workers": "1",
            },
            resource_set = shard_resources,
        )
        replies.append(reply)

    # Bazel 9.3 visits ready inputs from both ends. Offer slow cases at
    # both ends, but never require a scheduling order for correctness.
    ranked = sorted([(ms, i) for i, ms in SLOW_MS.items()], reverse = True) if ctx.attr.inventory == TIMED_INVENTORY else []
    priority = [replies[i] for _, i in ranked]
    remaining = [r for i, r in enumerate(replies) if not ranked or i not in SLOW_MS]
    ordered = priority[::2] + remaining + reversed(priority[1::2])

    out = ctx.actions.declare_file(ctx.label.name + ".tsv")
    args = ctx.actions.args()
    args.add_all(ordered)
    args.set_param_file_format("multiline")
    args.use_param_file("@%s", use_always = True)
    ctx.actions.run(
        executable = runner,
        inputs = ordered,
        outputs = [out],
        arguments = ["--collect", out.path, args],
        mnemonic = "Test262Collect",
    )
    return [
        DefaultInfo(files = depset([out])),
        # A focused build can request a page without reporting a partial grade.
        OutputGroupInfo(**{
            "page_%d" % n: depset(replies[n * _PAGE:(n + 1) * _PAGE])
            for n in range(len(plan.pages))
        }),
    ]

case_results = rule(
    implementation = _cases,
    attrs = {
        "inventory": attr.string(mandatory = True),
        "plan": attr.label(providers = [_Plan], mandatory = True),
        "_runner": attr.label(default = "//tests/conformance/report:case_runner", executable = True, cfg = "target"),
        "_embedder": attr.label(default = "//tests/conformance/embedder", executable = True, cfg = "target"),
    },
)
