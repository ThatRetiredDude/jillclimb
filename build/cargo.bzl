"""Export the interpreter inventory as a self-contained, disposable Cargo workspace."""

CargoPackages = provider("Interpreter libraries in this subtree.", fields = ["packages"])

def _package(crate, compile_data):
    return struct(
        name = crate.name,
        edition = crate.edition,
        root = crate.root,
        data = tuple(compile_data),
        proc_macro = crate.type == "proc-macro",
        deps = tuple(sorted([dep.crate_info.name for dep in crate.deps.to_list() + crate.proc_macro_deps.to_list()])),
    )

def cargo_package(crate, compile_data):
    """Keep the declared inputs, not rustc response files or coverage metadata."""
    packages = [_package(crate, compile_data)]
    for dep in crate.proc_macro_deps.to_list():
        packages.append(_package(dep.crate_info, []))
    return CargoPackages(packages = depset(packages))

def _write(ctx, path, text):
    file = ctx.actions.declare_file(ctx.label.name + "_inputs/" + path)
    ctx.actions.write(file, text)
    return file

def _workspace_impl(ctx):
    packages = depset(transitive = [tree[CargoPackages].packages for tree in ctx.attr.trees]).to_list()
    by_name = {}
    for package in packages:
        if package.name in by_name:
            fail("duplicate Cargo package: " + package.name)
        by_name[package.name] = package

    workspace_manifest = """[workspace]
resolver = "3"
members = ["crates/*"]
"""
    if not ctx.attr.placeholders:
        workspace_manifest += """
[workspace.package]
publish = false
"""
    files = {"Cargo.toml": _write(ctx, "Cargo.toml", workspace_manifest)}
    if ctx.attr.placeholders:
        # Never put private source, generated data or dependency names in a reservation.
        stub = _write(ctx, "lib.rs", """#![no_std]
#![forbid(unsafe_code)]
#![doc = include_str!("README.md")]
""")
        readme = _write(ctx, "README.md", """This prerelease reserves a package name for an interpreter in development.
It contains no implementation or public API. Do not use it as a dependency.
""")

    for name in sorted(by_name):
        package = by_name[name]
        directory = "crates/%s/" % name
        manifest = """[package]
name = "%s"
edition = "%s"
license = "Apache-2.0"
""" % (name, package.edition)
        if ctx.attr.placeholders:
            manifest += """version = "0.0.0-reserved.0"
description = "Placeholder for %s. No implementation yet."
documentation = "https://docs.rs/%s"
readme = "README.md"
include = ["lib.rs", "README.md"]

[lib]
path = "lib.rs"
""" % (name, name)
            files[directory + "lib.rs"] = stub
            files[directory + "README.md"] = readme
        else:
            manifest += """version = "0.0.0"
publish.workspace = true

[lib]
path = %s%s

[lints.rust]
unsafe_code = "forbid"

[dependencies]
""" % (json.encode(package.root.basename), "\nproc-macro = true" if package.proc_macro else "")
            for dep in package.deps:
                if dep not in by_name:
                    fail("%s depends on missing Cargo package %s" % (name, dep))

                # Cargo drops paths when packaging, so the version must also resolve.
                manifest += '%s = { path = "../%s", version = "=0.0.0" }\n' % (dep, dep)
            files[directory + package.root.basename] = package.root
            source_dir = package.root.short_path.rpartition("/")[0] + "/"
            for data in package.data:
                if not data.short_path.startswith(source_dir):
                    fail("%s has non-local compile data: %s" % (name, data.short_path))
                files[directory + data.short_path.removeprefix(source_dir)] = data
        path = directory + "Cargo.toml"
        files[path] = _write(ctx, path, manifest)

    # A single tree artifact drops stale members on rename. Dereference the
    # source symlinks that rules_rust creates beside generated include files.
    workspace = ctx.actions.declare_directory(ctx.label.name)
    pairs = ctx.actions.args()
    pairs.use_param_file("%s", use_always = True)
    pairs.set_param_file_format("multiline")
    for path, file in files.items():
        pairs.add(file)
        pairs.add(path)
    ctx.actions.run_shell(
        inputs = depset(files.values()),
        outputs = [workspace],
        arguments = [workspace.path, pairs],
        mnemonic = "CargoWorkspace",
        command = """
set -eu
while IFS= read -r source && IFS= read -r path; do
    dest="$1/$path"
    mkdir -p "${dest%/*}"
    cp -L "$source" "$dest"
done < "$2"
""",
    )
    return [DefaultInfo(files = depset([workspace]))]

cargo_workspace = rule(
    implementation = _workspace_impl,
    attrs = {
        "placeholders": attr.bool(),
        "trees": attr.label_list(providers = [CargoPackages], allow_empty = False),
    },
)
