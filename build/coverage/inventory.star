"""Configured test actions, their declared children and all interpreter archives."""

def format(target):
    options = build_options(target)
    if options["//command_line_option:is exec configuration"]:
        return ""

    # The panic link validates a separate, uninstrumented copy of the
    # libraries. Only the copies measured by the test binaries belong here.
    if options.get("//build/panic_check:checking", False):
        return ""
    if "jillclimb_source_coverage" not in options["//command_line_option:features"]:
        fail("use --config=source_coverage or --config=branch_coverage")
    ps = providers(target)
    crate = [v for k, v in ps.items() if k.endswith("%CrateInfo")][0]
    deps = [v for k, v in ps.items() if k.endswith("%DepInfo")][0]
    if crate.is_test:
        kind = "test"
    elif crate.output.extension == "rlib":
        kind = "library"
    elif any([c.owner.name.endswith("_core_only") for c in deps.transitive_crates.to_list()]):
        kind = "interpreter"
    else:
        kind = "host"
    env = ps["RunEnvironmentInfo"].environment if "RunEnvironmentInfo" in ps else {}
    key = env.get("JILLCLIMB_TEST_PROGRAM", "EMBEDDER")
    child = env.get(key, "-")
    if key == "PROFILE_WORKER":
        if kind != "test" or child != crate.output.short_path or env.get("SUITE") != target.label.name:
            fail("invalid supplemental worker for %s" % target.label)
    elif child == crate.output.short_path:
        fail("undeclared supplemental worker for %s" % target.label)
    actions = [a for a in target.actions if a.mnemonic == "TestRunner"]
    return "\t".join([
        "//%s:%s" % (target.label.package, target.label.name),
        kind,
        crate.name,
        crate.output.path,
        crate.output.short_path,
        str(len(actions)),
        child,
    ])
