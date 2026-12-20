"""Embed checked-in case directories, keeping upstream assets in runfiles."""

def case_directories(srcs):
    """Group the srcs by case for both the script and code_mode registries.

    Args:
      srcs: Text files from the case glob.

    Returns:
      A map from directories to filenames and quoted include_str! paths.
    """
    cases = {}
    for src in srcs:
        path = src.owner.name
        directory, _, filename = path.rpartition("/")
        if not directory:
            fail("expected a case directory for " + path)
        cases.setdefault(directory, {})[filename] = json.encode(path)
    return cases

def _index_impl(ctx):
    rows = []
    for name, files in sorted(case_directories(ctx.files.srcs).items()):
        entries = ["(%s, include_str!(%s))" % (json.encode(f), files[f]) for f in sorted(files)]
        rows.append("jillclimb_benchmark_inputs::Directory { name: %s, files: &[%s] }," % (json.encode(name), ", ".join(entries)))
    ctx.actions.write(ctx.outputs.out, "&[\n" + "\n".join(rows) + "\n]\n")

script_index = rule(
    implementation = _index_impl,
    attrs = {
        "srcs": attr.label_list(allow_files = True),
        "out": attr.output(mandatory = True),
    },
)
