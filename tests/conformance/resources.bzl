"""Local Bazel admission for upstream tests and their interpreter processes."""

# The test host holds fixtures, pending requests and the results inventory.
_HOST_MIB = 1024
_LANE_MIB = 3072
_CAPACITY = "//tests/conformance:capacity"

def _capacity_impl(ctx):
    # The stable status file changes on a different limit without stamping
    # binaries. The supervisor rejects an empty runfile before any guest work.
    out = ctx.actions.declare_file(ctx.label.name + ".txt")
    ctx.actions.run_shell(
        inputs = [ctx.info_file],
        outputs = [out],
        arguments = [ctx.info_file.path, out.path],
        command = """
            awk '$1 == "STABLE_JILLCLIMB_CGROUP_MAX" && NF == 2 {print %d, $2}' "$1" > "$2"
        """ % _HOST_MIB,
    )
    return [DefaultInfo(files = depset([out]))]

upstream_capacity = rule(implementation = _capacity_impl)

def _one_lane(_os, _inputs):
    return {"cpu": 1, "memory": _HOST_MIB + _LANE_MIB}

def _four_lanes(_os, _inputs):
    return {"cpu": 4, "memory": _HOST_MIB + 4 * _LANE_MIB}

def upstream_resources(lanes):
    """Reserve memory per shard and tell its supervisor the child pool size."""
    children = lanes * _LANE_MIB
    return struct(
        resource_set = {1: _one_lane, 4: _four_lanes}[lanes],
        data = [_CAPACITY],
        env = {
            "JILLCLIMB_WORKER_MEMORY_MIB": str(children),
            "JILLCLIMB_WORKER_CAPACITY": "$(rootpath %s)" % _CAPACITY,
        },
        tags = ["resources:memory:%d" % (_HOST_MIB + children)],
    )
