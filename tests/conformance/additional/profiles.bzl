"""Pinned supplemental profiles shared by both test suites and source coverage."""

PROFILES = [
    "jerry",
    "mjsunit",
    "non262",
    "jsc",
    "libjs",
    "quickjs_ng",
    "chakra",
    "duktape",
    "hermes",
    "boa",
    "acorn",
    "regexpp",
    "double_conversion",
    "ryu",
    "fast_float",
    "testfloat",
    "go_big",
    "cldr",
    "uca",
    "icu4c",
    "icu4x",
    "formatjs",
    "instant_addition",
    "moment",
]

STRICT_PROFILES = ["//tests/conformance/additional/%s:%s_strict" % (name, name) for name in PROFILES]
