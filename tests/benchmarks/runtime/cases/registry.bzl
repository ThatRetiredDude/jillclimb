"""Pair guest sources, input recipes and pins by their family directory."""

_SOURCE = ["source.js", "source.raw.js", "source.js.in"]

def _registry_impl(ctx):
    families = {}
    for src in ctx.files.srcs:
        path = src.owner.name
        parts = path.split("/")
        if len(parts) != 3:
            fail("expected <kind>/<family>/<file>, got " + path)
        kind, family, file = parts
        if not family or family.strip("abcdefghijklmnopqrstuvwxyz0123456789-"):
            fail("invalid case family " + path)
        if file not in _SOURCE + ["pins.tsv", "inputs.rs"]:
            fail("unknown case file " + path)
        families.setdefault((kind, family), {})[file] = json.encode(path)

    # Keep data builders and their dependencies out of the benchmark binaries.
    rows = []
    modules = []
    calls = []
    for kind, family in sorted(families):
        files = families[(kind, family)]
        directory = json.encode(kind + "/" + family)
        name = json.encode(family)
        ident = kind + "_" + family.replace("-", "_")
        sources = [files[f] for f in _SOURCE if f in files]
        if "pins.tsv" not in files:
            fail("missing pins.tsv in " + directory)
        if "inputs.rs" in files:
            modules.append("#[path = %s] mod %s;" % (files["inputs.rs"], ident))
        elif kind != "modules":
            fail("missing inputs.rs in " + directory)

        if kind == "json":
            if sources:
                fail("unexpected guest program in " + directory)
            source = "None"
            calls.append("%s::inputs(&mut |id, data| out.json(%s, id, data))?;" % (ident, directory))
        else:
            if len(sources) != 1:
                fail("expected one guest program in " + directory)
            variant = "Template" if "source.js.in" in files else "Literal"
            source = "Some(Source::%s(include_str!(%s)))" % (variant, sources[0])
            if kind == "stress":
                cells = "%s::inputs(&out.catalogs)" % ident
            elif "inputs.rs" in files:
                cells = "%s::inputs(%s)" % (ident, name)
            else:
                cells = "[Cell::new(%s, [])]" % name
            calls.append("out.modules(%s, %s)?;" % (directory, cells))
        rows.append("Family { directory: %s, source: %s, pins: include_str!(%s) }," %
                    (directory, source, files["pins.tsv"]))

    ctx.actions.write(ctx.outputs.index, "const FAMILIES: &[Family] = &[\n" + "\n".join(rows) + "\n];\n")
    imports = "\nuse anyhow::Result;\nuse crate::generator::{Cell, Output};\n"
    body = "pub fn generate(out: &mut Output) -> Result<()> {\n" + "\n".join(calls) + "\nOk(())\n}\n"
    catalogs = []
    for file in ctx.files.catalogs:
        count = int(file.basename.removesuffix(".txt"))
        catalogs.append("(%s, include_str!(%s))," % (count, json.encode(file.owner.name)))
    data = "pub const CATALOGS: &[(usize, &str)] = &[\n" + "\n".join(catalogs) + "\n];\n"
    ctx.actions.write(ctx.outputs.recipes, "\n".join(modules) + imports + data + body)

registry = rule(
    implementation = _registry_impl,
    attrs = {
        "catalogs": attr.label_list(allow_files = [".txt"]),
        "index": attr.output(mandatory = True),
        "recipes": attr.output(mandatory = True),
        "srcs": attr.label_list(allow_files = True),
    },
)
