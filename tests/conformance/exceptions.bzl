"""Exact, reasoned exceptions shared by conformance suite declarations."""

def _field(text):
    if type(text) != "string" or not text.strip() or "\t" in text or "\r" in text or "\n" in text:
        fail("expected a nonempty single-line exception field, got %r" % text)
    return text

def exception(observation, reason, kind = "EXCEPTION"):
    """Review one mismatch. INVALID_TEST also requires a merged correction."""
    if kind not in ("EXCEPTION", "CONFLICT", "INVALID_TEST"):
        fail("unknown exception kind %r" % kind)
    return struct(kind = kind, observation = _field(observation), reason = _field(reason))

def correction_ids(merged_corrections):
    """Reviewers verify the upstream merge. Pin its commit for offline runs."""
    for case, commit in merged_corrections.items():
        if len(commit) != 40 or not all([c in "0123456789abcdef" for c in commit.elems()]):
            fail("expected a merged upstream commit for " + case)
    return "\n".join([_field(case) for case in merged_corrections])

def _table_impl(ctx):
    out = ctx.actions.declare_file(ctx.label.name + ".tsv")
    ctx.actions.write(out, "".join(ctx.attr.rows))
    return [DefaultInfo(files = depset([out]))]

_table = rule(
    implementation = _table_impl,
    attrs = {"rows": attr.string_list(mandatory = True)},
)

def exception_table(name, exceptions):
    """Accept a dictionary of exact IDs or a label to a reviewed TSV."""
    if type(exceptions) == "string":
        return _field(exceptions)
    rows = []
    for case, entry in sorted(exceptions.items()):
        if _field(case) == "*" or case.startswith("!"):
            fail("exceptions require exact case IDs")
        rows.append("%s\t%s\t%s\t%s\n" % (case, entry.kind, entry.observation, entry.reason))
    _table(name = name + "_exceptions", rows = rows, testonly = True)
    return ":" + name + "_exceptions"
