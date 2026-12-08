"""Pinned engine runfiles and supported host platforms."""

ENGINES = {
    "BUN": "@oracle_bun//:bun",
    "NODE": "@oracle_node//:bin/node",
    "QJS": "@oracle_qjs//file",
}

PLATFORMS = [
    "@platforms//cpu:x86_64",
    "@platforms//os:linux",
]
