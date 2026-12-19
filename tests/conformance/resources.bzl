"""Keep test actions and strict report builds on the same Bazel budget."""

# Allow 1 GiB for the supervisor and 3 GiB for one reusable child.
_SHARD_MIB = 4096

SHARD_TAGS = ["cpu:1", "resources:memory:%d" % _SHARD_MIB]

def shard_resources(_os, _inputs):
    """Local scheduler estimates for a ConformanceShard action."""
    return {"cpu": 1, "memory": _SHARD_MIB}
