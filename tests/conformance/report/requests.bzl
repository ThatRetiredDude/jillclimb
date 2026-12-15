"""Make the validated list of missed cases an input to the comparison test."""

def _requests(ctx):
    # The report's staging directory is temporary. Copy the list so Bazel
    # keys the test on the IDs, not the path or a stale symlink to that file.
    path = ctx.getenv("JILLCLIMB_MISSES")
    ctx.file("cases.json", ctx.read(path) if path else "[]", executable = False)
    ctx.file("BUILD.bazel", 'exports_files(["cases.json"])\n')

comparison_requests = repository_rule(implementation = _requests)
