"""Supply both benchmark engines with the same checked UTF-8 files."""

def _fixtures_impl(ctx):
    out = ctx.actions.declare_directory(ctx.label.name)
    ctx.actions.run(
        executable = ctx.executable.generator,
        arguments = [out.path],
        outputs = [out],
        mnemonic = "RuntimeFixtures",
    )
    return [DefaultInfo(files = depset([out]))]

fixtures = rule(
    implementation = _fixtures_impl,
    attrs = {
        "generator": attr.label(mandatory = True, executable = True, cfg = "exec"),
    },
)
