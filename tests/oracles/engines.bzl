"""Pinned engine runfiles and supported host platforms."""

ENGINES = {
    "BUN": "@oracle_bun//:bun",
    "NODE": "@oracle_node//:bin/node",
    "QJS": "@oracle_qjs//file",
}

BROWSER_ENGINES = {
    "JSC": ENGINES["BUN"],
    "SPIDERMONKEY": "@oracle_spidermonkey//:js140",
    "V8": ENGINES["NODE"],
}

PLATFORMS = [
    "@platforms//cpu:x86_64",
    "@platforms//os:linux",
]
