"""Use the same suite lists and pinned inventories for testing and reporting."""

load("//tests/conformance/additional:profiles.bzl", "STRICT_PROFILES")
load(":results.bzl", "suite_results")

PRIMARY = [
    "//tests/conformance:test262",
    "//tests/conformance:parser",
    "//tests/conformance:json",
    "//tests/conformance:promises",
    "//tests/conformance:normalization",
    "//tests/conformance:segmentation",
    "//tests/conformance/wasm:core",
    "//tests/conformance/wasm_js:api",
]

PROFILES = PRIMARY + STRICT_PROFILES

_Profile = provider(fields = ["entry"])

def _profile_impl(ctx):
    return [_Profile(entry = {
        "label": ctx.attr.test_label,
        "title": ctx.attr.title,
        "shards": ctx.attr.shards,
        "count": ctx.attr.count,
        "proposals": ctx.attr.proposals,
        "staging": ctx.attr.staging,
        "implementation_details": ctx.attr.implementation_details,
        "merged_corrections": ctx.attr.merged_corrections,
        "count_files": ctx.attr.count_files,
    })]

_profile = rule(
    implementation = _profile_impl,
    attrs = {
        "test_label": attr.string(mandatory = True),
        "title": attr.string(mandatory = True),
        "shards": attr.int(),
        "count": attr.int(),
        "proposals": attr.int(),
        "staging": attr.int(),
        "implementation_details": attr.string_list(),
        "merged_corrections": attr.string_dict(),
        "count_files": attr.string_list(),
    },
)

def describe(name, title, count = 0, shards = 1, proposals = 0, count_files = [], implementation_details = [], lanes = 1, staging = 0, merged_corrections = {}):
    """Register a case inventory or mandatory, independently counted replays."""
    if bool(count) == bool(count_files) or not title:
        fail("expected a title and either a case count or assertion counts")

    # Proposal and staging inventories can overlap.
    if count_files:
        if shards != 1 or proposals or staging or implementation_details or merged_corrections or len({f: True for f in count_files}) != len(count_files):
            fail("expected distinct assertion counts from one unsharded suite")
    elif not (0 <= proposals and 0 <= staging and max(proposals, staging) + len(implementation_details) < count and 1 <= shards and shards <= count):
        fail("invalid case or shard counts")
    _profile(
        name = name + "_profile",
        test_label = "//%s:%s" % (native.package_name(), name),
        title = title,
        count = count,
        shards = shards,
        proposals = proposals,
        staging = staging,
        implementation_details = implementation_details,
        merged_corrections = merged_corrections,
        count_files = count_files,
        visibility = ["//tests/conformance/report:__pkg__"],
    )

    # Reading the catalog alone must not execute the suites.
    suite_results(
        name = name + "_results",
        suite = ":" + name,
        shards = shards,
        count_files = count_files,
        lanes = lanes,
        tags = ["manual"],
        testonly = True,
        visibility = ["//tests/conformance/report:__pkg__"],
    )

def _catalog_impl(ctx):
    entries = []
    for target in ctx.attr.profiles:
        entry = target[_Profile].entry
        entries.append(dict(entry, source = ctx.attr.sources[entry["label"]]))
    output = ctx.actions.declare_file(ctx.label.name + ".json")
    ctx.actions.write(output, json.encode(entries))
    return [DefaultInfo(files = depset([output]))]

catalog = rule(
    implementation = _catalog_impl,
    attrs = {
        "sources": attr.string_dict(mandatory = True),
        "profiles": attr.label_list(
            default = [p + "_profile" for p in PROFILES],
            providers = [_Profile],
        ),
    },
)
