"""Individual, inert, SHA-256-pinned GitHub files from one revision."""

_HEX = "0123456789abcdef"
_PATH_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-+/"
_RESERVED = [
    "build",
    "build.bazel",
    "files",
    "manifest.tsv",
    "module.bazel",
    "repo.bazel",
    "workspace",
    "workspace.bazel",
]

def _is_hex(value, size):
    return len(value) == size and all([c in _HEX for c in value.elems()])

def _path(value, allowed = _PATH_CHARS):
    if not all([c in allowed for c in value.elems()]):
        return False
    for part in value.split("/"):
        if not part or part.startswith(".") or part.endswith("."):
            return False
    return True

def _fixture_path(path):
    # JS intrinsic and symbol names can contain literal '%' and '@'.
    # Disallow Bazel repository labels and pre-escaped URL components.
    if path.startswith("@") or not _path(path, _PATH_CHARS + "%@"):
        return False
    for suffix in path.lower().split("%")[1:]:
        if _is_hex(suffix[:2], 2):
            return False
    return True

def _output(path, flatten):
    return path.rpartition("/")[2] if flatten else path

def _check(project, revision, files, flatten = False):
    if not _path(project) or len(project.split("/")) != 2:
        return "expected a GitHub owner/repository"
    if not _is_hex(revision, 40):
        return "expected a full commit SHA"
    if not files:
        return "empty upstream inventory"

    # Do this before scheduling even the first download. Bazel must never
    # see a package boundary or a build program from an upstream checkout.
    seen = {}
    for path in sorted(files, key = lambda name: name.lower()):
        output = _output(path, flatten)
        lower = output.lower()
        parts = lower.split("/")

        # JetStream distributes binaries in lowercase build/ directories.
        # Continue rejecting every spelling of a BUILD file.
        directories = path.split("/")[:-1]
        if any([p.lower() in _RESERVED and p != "build" for p in directories]):
            return "invalid fixture directory: %s" % path
        if not _fixture_path(path) or output.startswith("@") or parts[-1] in _RESERVED or lower.endswith(".bzl"):
            return "invalid fixture path: %s" % path
        if any(["/".join(parts[:n + 1]) in seen for n in range(len(parts))]):
            return "case-insensitive fixture collision: %s" % path
        seen[lower] = True
        if not _is_hex(files[path], 64):
            return "expected a SHA-256 for %s" % path
    return None

def _upstream_files_impl(ctx):
    files = ctx.attr.files
    error = _check(ctx.attr.project, ctx.attr.revision, files, ctx.attr.flatten)
    if error:
        fail(error)

    base = "https://raw.githubusercontent.com/%s/%s/" % (ctx.attr.project, ctx.attr.revision)

    # Keep consumer labels independent of versioned upstream directories.
    sources = {_output(path, ctx.attr.flatten): path for path in files}
    paths = sorted(sources)
    groups = {"files": paths}
    for name, directory in ctx.attr.filegroups.items():
        if not _path(name) or "/" in name or name.lower() in _RESERVED or name in sources:
            fail("invalid fixture group name: " + name)
        members = [p for p in paths if p.startswith(directory + "/")]
        if not members:
            fail("no pinned files under " + directory)
        groups[name] = members
    for offset in range(0, len(paths), 8):
        pending = []
        for path in paths[offset:offset + 8]:
            source = sources[path]
            url = base + source.replace("%", "%25")
            pending.append(ctx.download(
                url = url,
                output = path,
                sha256 = files[source],
                canonical_id = url,
                block = False,
            ))
        for request in pending:
            request.wait()

    ctx.file("manifest.tsv", "".join(["%s\t%s\n" % (p, files[sources[p]]) for p in paths]), executable = False)
    build = ["exports_files(%r)" % (["manifest.tsv"] + paths)]
    for name, members in groups.items():
        build.append('filegroup(name = %r, srcs = %r, visibility = ["//visibility:public"])' % (name, members))
    ctx.file("BUILD.bazel", "\n".join(build) + "\n", executable = False)
    return ctx.repo_metadata(reproducible = True)

upstream_files = repository_rule(
    implementation = _upstream_files_impl,
    attrs = {
        "project": attr.string(mandatory = True),
        "revision": attr.string(mandatory = True),
        "files": attr.string_dict(mandatory = True),
        "filegroups": attr.string_dict(doc = "Map a target name to a directory of pinned files."),
        "flatten": attr.bool(),
    },
)

def _controls_impl(_ctx):
    project = "example/repository"
    revision = "a" * 40
    digest = "b" * 64
    valid = {
        "tests/%IteratorPrototype%.js": digest,
        "tests/Iterator.prototype.@@toStringTag.js": digest,
        "src/LICENSE.txt": digest,
        "src/build/test.wasm": digest,
    }
    if _check(project, revision, valid):
        return [AnalysisTestResultInfo(success = False, message = "valid inventory rejected")]

    # Flattening must not overwrite a file or expose a repository label.
    for path in ["other/A", "other/@repo"]:
        if not _check(project, revision, {"dir/a": digest, path: digest}, flatten = True):
            return [AnalysisTestResultInfo(success = False, message = "invalid flat output accepted: " + path)]
    invalid = [
        ("example/../repository", revision, valid),
        (project, "main", valid),
        (project, revision, {}),
        (project, revision, {"a": ""}),
        (project, revision, {"A": digest, "a": digest}),
        (project, revision, {"src": digest, "SRC/test": digest}),
    ]
    for path in ["../a", "/a", "@a", "%2f", "a/%2E/b", "a?b", "sub/BUILD", "sub/build", "sub/BUILD/a", "BUILD.bazel", "a.bzl", "manifest.tsv"]:
        invalid.append((project, revision, {path: digest}))
    for args in invalid:
        if not _check(*args):
            return [AnalysisTestResultInfo(success = False, message = "invalid inventory accepted: " + repr(args))]
    return [AnalysisTestResultInfo(success = True, message = "")]

upstream_files_test = rule(implementation = _controls_impl, analysis_test = True)
