"""Build the shared inputs for fixed runs, Divan and Callgrind."""

def _fixtures_impl(ctx):
    out = ctx.actions.declare_directory(ctx.label.name)
    args = ctx.actions.args()
    args.add(out.path)
    manifests = ctx.files.manifests
    args.add_all(manifests)
    ctx.actions.run(
        executable = ctx.executable.generator,
        arguments = [args],
        inputs = depset(ctx.files.data + manifests),
        outputs = [out],
        mnemonic = "BenchmarkFixtures",
    )
    return [DefaultInfo(files = depset([out]))]

fixtures = rule(
    implementation = _fixtures_impl,
    attrs = {
        "data": attr.label_list(allow_files = True),
        "manifests": attr.label_list(allow_files = [".tsv"]),
        "generator": attr.label(mandatory = True, executable = True, cfg = "exec"),
    },
)

_CaseInfo = provider("An assembled benchmark.", fields = {"dir": "Tree of guest source and assets."})
_ID_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"

def declare_case(rule_type, name, **kwargs):
    """Keep case assembly opt-in and return its label for case_suite."""
    rule_type(name = name, testonly = True, tags = ["manual"], **kwargs)
    return ":" + name

def case_inputs():
    """Track the action inputs as a recipe takes their paths."""
    files = []

    def path(file):
        if file == None:
            return None
        files.append(file)
        return file.path

    return struct(path = path, files = files)

def assemble_case(ctx, recipe, files):
    """Build an independently cacheable case.

    Args:
      ctx: Case rule context with an exec-configured _generator.
      recipe: JSON value consumed by the suite's generator.
      files: File objects referenced in the recipe.

    Returns:
      Providers exposing the case directory to the suite.
    """
    if not all([c in _ID_CHARS for c in ctx.label.name.elems()]):
        fail("invalid benchmark case ID: " + ctx.label.name)
    out = ctx.actions.declare_directory("fixtures/" + ctx.label.name)
    params = ctx.actions.args()
    params.add(json.encode(recipe))
    params.use_param_file("%s", use_always = True)
    params.set_param_file_format("multiline")
    ctx.actions.run(
        executable = ctx.executable._generator,
        arguments = [out.path, params],
        inputs = depset(files),
        outputs = [out],
        mnemonic = "AssembleBenchmarkCase",
        progress_message = "Assembling %{label}",
    )
    return [DefaultInfo(files = depset([out])), _CaseInfo(dir = out)]

def _suite_impl(ctx):
    manifest = ctx.actions.declare_file("fixtures/" + ctx.label.name + ".tsv")
    dirs = [case[_CaseInfo].dir for case in ctx.attr.cases]
    for d in dirs:
        if d.dirname != manifest.dirname:
            fail("declare the suite alongside %s" % d.owner)
    ids = [d.basename for d in dirs]
    for name in ctx.attr.defaults:
        if name not in ids:
            fail("unknown default case: " + name)
    header = "\t".join([ctx.attr.suite, str(len(ids)), ",".join(ctx.attr.defaults)])
    ctx.actions.write(manifest, "\n".join([header] + ids) + "\n")
    return [
        DefaultInfo(files = depset([manifest] + dirs)),
        OutputGroupInfo(manifest = depset([manifest])),
    ]

case_suite = rule(
    doc = "List sibling case targets in shard order.",
    implementation = _suite_impl,
    attrs = {
        "cases": attr.label_list(providers = [_CaseInfo], mandatory = True, allow_empty = False),
        "suite": attr.string(mandatory = True, doc = "Suite name in reports."),
        "defaults": attr.string_list(mandatory = True, allow_empty = False, doc = "Default Divan selection."),
    },
)
