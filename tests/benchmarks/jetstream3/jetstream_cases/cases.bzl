"""JetStream guest programs and their checks, assembled in upstream load order."""

load("//tests/benchmarks:fixtures.bzl", "assemble_case", "case_inputs", "declare_case")

_DRIVER = "@benchmark_jetstream3//:JetStreamDriver.js"

_GENERATOR = attr.label(
    default = Label(":generate"),
    executable = True,
    cfg = "exec",
)

_SCRIPTS = attr.label_list(allow_files = [".js"], allow_empty = False)

def _file(default = None, mandatory = False):
    return attr.label(allow_single_file = True, default = Label(default) if default else None, mandatory = mandatory)

def _script_impl(ctx):
    inputs = case_inputs()
    seed = None
    if ctx.file.driver:
        seed = dict(
            driver = inputs.path(ctx.file.driver),
            reset = inputs.path(ctx.file.reset),
            template = inputs.path(ctx.file.seed_template),
        )
    wrapper = None
    if ctx.file.wrapper:
        wrapper = dict(
            template = inputs.path(ctx.file.wrapper),
            shim = inputs.path(ctx.file.shim),
        )
    recipe = dict(script = dict(
        files = [inputs.path(f) for f in ctx.files.scripts],
        seed = seed,
        setup = inputs.path(ctx.file.setup),
        wrapper = wrapper,
        run = inputs.path(ctx.file.run),
        substitutions = ctx.attr.substitutions,
    ))
    return assemble_case(ctx, recipe, inputs.files)

_script = rule(
    implementation = _script_impl,
    attrs = {
        "driver": _file(),
        "reset": _file(),
        "run": _file(mandatory = True),
        "scripts": _SCRIPTS,
        "seed_template": _file(),
        "setup": _file(),
        "shim": _file(),
        "substitutions": attr.string_dict(),
        "wrapper": _file(),
        "_generator": _GENERATOR,
    },
)

def js_case(name, scripts, seed = False, seed_template = None, setup = None, wrapper = None, shim = None, run = None, iterations = None, date_hash = None):
    """Run one checked iteration unless given a count, a date hash or a guest check.

    Args:
        name: Upstream case ID.
        scripts: Source labels in load order.
        seed: Install and reset JetStream's deterministic random generator.
        seed_template: Wrap that generator, for instance to set strict mode. Implies seed.
        setup: Guest setup to run after installing any random generator.
        wrapper: Template to bind the first bundle's return value.
        shim: Guest shim to insert in the wrapper.
        run: File with a case-specific guest check.
        iterations: Number of checked benchmark iterations.
        date_hash: Expected unsigned hash for each date-format result.

    Returns:
        The label of the assembled case.
    """
    if (shim == None) != (wrapper == None):
        fail("bundle wrapper and shim must be supplied together")
    if len([v for v in [run, iterations, date_hash] if v != None]) > 1:
        fail("choose one of run, iterations or date_hash")
    substitutions = {}
    if date_hash != None:
        if type(date_hash) != "int" or date_hash < 0 or date_hash >= (1 << 32):
            fail("date_hash must be an unsigned 32-bit integer")
        run = "shared/date_format.js.in"
        substitutions["hash"] = str(date_hash)
    elif run == None:
        n = 1 if iterations == None else iterations
        if type(n) != "int" or n <= 0:
            fail("iterations must be a positive integer")
        run = "shared/benchmark.js.in"
        substitutions["iterations"] = str(n)
    seeded = seed or seed_template != None
    return declare_case(
        _script,
        name = name,
        driver = _DRIVER if seeded else None,
        reset = "shared/reset.js" if seeded else None,
        run = run,
        scripts = scripts,
        seed_template = seed_template,
        setup = setup,
        shim = shim,
        substitutions = substitutions,
        wrapper = wrapper,
    )

def _preloaded_impl(ctx):
    inputs = case_inputs()
    assets = []
    for key, target in ctx.attr.preload.items():
        [file] = target.files.to_list()
        assets.append((key, inputs.path(file)))
    recipe = dict(preloaded = dict(
        files = [inputs.path(f) for f in ctx.files.scripts],
        assets = assets,
        preload = inputs.path(ctx.file._preload),
        scheduled = inputs.path(ctx.file._scheduled),
        scheduling = inputs.path(ctx.file.scheduling),
        iteration = inputs.path(ctx.file.iteration),
        check = inputs.path(ctx.file.check),
    ))
    return assemble_case(ctx, recipe, inputs.files)

_preloaded = rule(
    implementation = _preloaded_impl,
    attrs = {
        "check": _file(mandatory = True),
        "iteration": _file("shared/iteration.js"),
        "preload": attr.string_keyed_label_dict(allow_files = True, allow_empty = False),
        "scheduling": _file(),
        "scripts": _SCRIPTS,
        "_generator": _GENERATOR,
        "_preload": _file("shared/preload.raw.js"),
        "_scheduled": _file("shared/scheduled.js.in"),
    },
)

def preloaded_case(name, **kwargs):
    """Bind each guest preload key to a file label, preserving insertion order."""
    return declare_case(_preloaded, name, **kwargs)

def _web_tooling_impl(ctx):
    inputs = case_inputs()
    edit = None
    if ctx.file.match:
        edit = dict(
            target = inputs.path(ctx.file.match),
            replacement = inputs.path(ctx.file.replacement),
            setup = inputs.path(ctx.file.setup),
        )
    recipe = dict(web_tooling = dict(
        driver = inputs.path(ctx.file._driver),
        data = {f.owner.name: inputs.path(f) for f in ctx.files._data},
        benchmark = inputs.path(ctx.file._benchmark),
        preload = inputs.path(ctx.file._preload),
        bundle = inputs.path(ctx.file.bundle),
        edit = edit,
        run = inputs.path(ctx.file._run),
        check = inputs.path(ctx.file.check),
        note = ctx.attr.note,
    ))
    return assemble_case(ctx, recipe, inputs.files)

_web_tooling = rule(
    implementation = _web_tooling_impl,
    attrs = {
        "bundle": _file(mandatory = True),
        "check": _file(mandatory = True),
        "match": _file(),
        "note": attr.string(),
        "replacement": _file(),
        "setup": _file(),
        "_benchmark": _file("@benchmark_jetstream3//:web-tooling-benchmark/benchmark.js"),
        "_data": attr.label(default = Label("@benchmark_jetstream3//:web_tooling_data")),
        "_driver": _file(_DRIVER),
        "_generator": _GENERATOR,
        "_preload": _file("shared/preload.raw.js"),
        "_run": _file("shared/wtb.js.in"),
    },
)

def web_tooling_case(name, match = None, replacement = None, setup = None, **kwargs):
    """Inspect the result of the bundle's runTest call.

    Args:
        name: Upstream case ID.
        match: File containing the bundle text to replace.
        replacement: Guest code to use in its place.
        setup: Optional guest code to run before the edited bundle.
        **kwargs: Bundle label, guest check and optional report note.

    Returns:
        The label of the assembled case.
    """
    if (match == None) != (replacement == None) or (setup != None and match == None):
        fail("bundle edits require a match and replacement")
    return declare_case(_web_tooling, name, match = match, replacement = replacement, setup = setup, **kwargs)

def _wsl_impl(ctx):
    inputs = case_inputs()
    recipe = dict(wsl = dict(
        driver = inputs.path(ctx.file._driver),
        files = {f.owner.name: inputs.path(f) for f in ctx.files._sources},
        run = inputs.path(ctx.file.run),
    ))
    return assemble_case(ctx, recipe, inputs.files)

_wsl = rule(
    implementation = _wsl_impl,
    attrs = {
        "run": _file(mandatory = True),
        "_driver": _file(_DRIVER),
        "_generator": _GENERATOR,
        "_sources": attr.label(default = Label("@benchmark_jetstream3//:wsl_sources")),
    },
)

def wsl_case(name, run):
    """Use the driver's WSL source list in its original order."""
    return declare_case(_wsl, name, run = run)
