"""Derive report links from the same GitHub pins used to fetch the tests."""

# Link the selected test directory (or the specific file for single-file
# profiles), not the default branch or an unrelated upstream test runner.
_SUPPLEMENTAL = {
    "jerry": "tests/jerry",
    "mjsunit": "test/mjsunit/es6",
    "non262": "js/src/tests/non262/RegExp",
    "jsc": "JSTests/stress",
    "libjs": "Tests/LibJS/Runtime",
    "quickjs_ng": "tests",
    "chakra": "test/Array",
    "duktape": "tests/ecmascript/bi-json",
    "hermes": "test/hermes",
    "boa": "core/engine/src/builtins",
    "acorn": "test/tests-class-features-2022.js",
    "regexpp": "test/fixtures/parser/literal",
    "double_conversion": "test/cctest",
    "ryu": "ryu/tests/d2s_test.cc",
    "fast_float": "tests/javascript_fmt.cpp",
    "go_big": "src/math/big/int_test.go",
    "cldr": "common/testData/localeIdentifiers",
    "uca": "unicodetools/data/uca/17.0.0/CollationTest",
    "icu4c": "icu4c/source/test/testdata/casing.txt",
    "icu4x": "components/plurals/tests/fixtures/categories.json",
    "formatjs": "packages/intl-numberformat/tests/notation-composition.test.ts",
    "instant_addition": "polyfill/test/thorough/instantaddition.snapshot.json",
    "moment": "tests/zones",
}

def _link(project, revision, path, kind = "tree"):
    if len(revision) != 40 or not all([c in "0123456789abcdef" for c in revision.elems()]):
        fail("expected a GitHub commit for " + project)
    return ("https://github.com/%s/%s/%s/%s" % (project, kind, revision, path)).rstrip("/")

def _literal(text, key):
    # Fail closed on a missing, ambiguous or nonliteral pin. Never substitute
    # a branch name or a second, manually maintained copy of the commit.
    values = []
    for line in text.splitlines():
        field, sep, value = line.strip().partition(" = ")
        if sep and field == key:
            values.append(json.decode(value.rstrip(",")))
    if len(values) != 1:
        fail("expected one literal " + key)
    return values[0]

def _archive(text, name, path):
    blocks = [b for b in text.split("\nhttp_archive(") if 'name = "%s",' % name in b]
    if len(blocks) != 1:
        fail("expected one archive for " + name)
    url = _literal(blocks[0].split("\nhttp_file(")[0], "url")
    project, revision = url.removeprefix("https://codeload.github.com/").split("/tar.gz/")
    return _link(project, revision, path)

def _sources(ctx):
    primary = ctx.read(Label("//tests/conformance:upstreams.MODULE.bazel"))
    wasm = ctx.read(Label("//tests/conformance/wasm:upstreams.MODULE.bazel"))
    testfloat = ctx.read(Label("//build/testfloat:berkeley.MODULE.bazel"))
    ucd = _literal(primary, "UCD")
    owner, repo, revision, directory = ucd.removeprefix("https://raw.githubusercontent.com/").split("/", 3)
    links = {
        "//tests/conformance:test262": _archive(primary, "test262_data", "test"),
        "//tests/conformance:parser": _archive(primary, "parser_data", ""),
        "//tests/conformance:json": _archive(primary, "json_data", "test_parsing"),
        "//tests/conformance:promises": _archive(primary, "promises_data", "lib/tests"),
        "//tests/conformance:normalization": _link(owner + "/" + repo, revision, directory + "NormalizationTest.txt", "blob"),
        "//tests/conformance:segmentation": _link(owner + "/" + repo, revision, directory + "auxiliary"),
        "//tests/conformance/wasm:core": _archive(wasm, "wasm_spec", "test/core"),
        "//tests/conformance/wasm_js:api": _archive(wasm, "wasm_spec", "test/js-api"),
        # Frozen vectors: link the generator itself, not the license files.
        "//tests/conformance/additional/testfloat:testfloat_strict": _archive(testfloat, "berkeley_testfloat", "source"),
    }
    for name, path in _SUPPLEMENTAL.items():
        package = "//tests/conformance/additional/" + name
        text = ctx.read(Label(package + ":pins.MODULE.bazel"))
        kind = "blob" if '"' + path + '"' in text else "tree"
        if kind == "tree" and '"' + path + "/" not in text:
            fail("no pinned fixtures under " + path)
        links[package + ":" + name + "_strict"] = _link(_literal(text, "project"), _literal(text, "revision"), path, kind)
    ctx.file("BUILD.bazel", "")
    ctx.file("sources.bzl", "SOURCES = %s\n" % repr(links))

upstream_links = repository_rule(implementation = _sources)
